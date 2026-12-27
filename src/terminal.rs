//! A terminal owns the keyboard, not the program or debugger. Studio stays
//! the sole process supervisor, so F5 and Stop behave like the embedded pane.
//! No command string is built from a project path, output or keyboard data.
mod desktop;

use crate::debugger::{LINE_LIMIT, attach::local, output::Pending};
use local::Stream;
use std::ffi::OsString;
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

const MAX_PACKET: usize = 64 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(8);
const VERSION: &[u8] = b"LitrityTerminal/2\n";

pub(crate) enum Notice {
    Ready,
    Line(Option<String>),
    Closed,
}

enum Message {
    Output(Pending),
    Read,
    Finish(String),
}

/// The UI never waits for a socket, a process, or a terminal response.
/// Output is already byte-limited by the program reader. Coalesce small
/// writes so an application that prints single bytes cannot fill a queue.
pub(crate) struct Bridge {
    outbound: mpsc::Sender<Message>,
    output: Pending,
    inbox: Receiver<Notice>,
    cancel: Arc<AtomicBool>,
    delivered: bool,
    #[cfg(test)]
    exited: Option<Receiver<bool>>,
}

impl Bridge {
    pub fn launch(intro: String, limit: String) -> io::Result<Self> {
        let (outbound, messages) = mpsc::channel();
        let (notices, inbox) = mpsc::sync_channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        #[cfg(test)]
        let (exit, exited) = mpsc::channel();
        thread::Builder::new()
            .name("studio-terminal".into())
            .spawn(move || {
                let result = connect(&flag).and_then(|(stream, child)| {
                    let session = serve(stream, &intro, &limit, &messages, &notices);
                    // A launcher may stay open after a short-lived program.
                    // Notify Studio before waiting for the user to close it.
                    drop(notices);
                    if let Some(mut child) = child {
                        #[cfg(windows)]
                        if flag.load(Ordering::Acquire) || session.is_err() {
                            // Stop owns this one helper. Give it time to release
                            // a pending read before forcing the process to exit.
                            let deadline = Instant::now() + Duration::from_secs(2);
                            while child.try_wait()?.is_none() {
                                if Instant::now() >= deadline {
                                    let _ = child.kill();
                                    break;
                                }
                                thread::sleep(Duration::from_millis(20));
                            }
                        }
                        let _status = child.wait()?;
                        #[cfg(test)]
                        let _ = exit.send(_status.success());
                    } else {
                        #[cfg(test)]
                        let _ = exit.send(true);
                    }
                    session
                });
                #[cfg(test)]
                if let Err(error) = &result {
                    eprintln!("terminal worker: {error}");
                }
                drop(result);
            })?;
        Ok(Self {
            outbound,
            output: Pending::default(),
            inbox,
            cancel,
            delivered: false,
            #[cfg(test)]
            exited: Some(exited),
        })
    }

    pub fn output(&self, bytes: &[u8]) {
        if let Some(token) = self.output.push(bytes) {
            let _ = self.outbound.send(Message::Output(token));
        }
    }

    pub fn read_line(&self) {
        let _ = self.outbound.send(Message::Read);
    }

    pub fn next(&self) -> Option<Notice> {
        match self.inbox.try_recv() {
            Ok(value) => Some(value),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Notice::Closed),
        }
    }

    pub fn finish(mut self, text: String) {
        self.delivered = self.outbound.send(Message::Finish(text)).is_ok();
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if !self.delivered {
            self.cancel.store(true, Ordering::Release);
        }
    }
}

fn connect(cancel: &AtomicBool) -> io::Result<(Stream, Option<std::process::Child>)> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| io::ErrorKind::Other)?;
    let secret: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let (listener, port) = local::bind(&secret)?;
    listener.set_nonblocking(true)?;
    let mut child = desktop::launch(port, &secret)?;
    let deadline = Instant::now() + HANDSHAKE;
    let mut reaped = false;
    loop {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            if !reaped {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(io::ErrorKind::TimedOut.into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                // Winsock inherits nonblocking mode from the listener. Read
                // the identity and ready response on a blocking worker socket.
                stream.set_nonblocking(false)?;
                if local::prepare(&stream).is_err() {
                    continue;
                }
                stream.set_read_timeout(Some(Duration::from_millis(450)))?;
                let mut proof = [0u8; 64];
                if stream.read_exact(&mut proof).is_err() || proof != secret.as_bytes() {
                    continue;
                }
                stream.set_read_timeout(None)?;
                stream.set_write_timeout(Some(Duration::from_secs(3)))?;
                stream.write_all(VERSION)?;
                return Ok((stream, (!reaped).then_some(child)));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if !reaped && let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::ErrorKind::NotConnected.into());
            }
            // Terminal servers may hand the request to an existing process.
            reaped = true;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn packet(out: &mut impl Write, kind: u8, data: &[u8]) -> io::Result<()> {
    if data.len() > MAX_PACKET {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut header = [kind; 5];
    header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    out.write_all(&header)?;
    out.write_all(data)
}

fn receive(input: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0; 5];
    input.read_exact(&mut header)?;
    let n = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    if n > MAX_PACKET {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut packet = vec![0; n];
    input.read_exact(&mut packet)?;
    Ok((header[0], packet))
}

fn serve(
    mut stream: Stream,
    caption: &str,
    limit: &str,
    messages: &Receiver<Message>,
    notices: &SyncSender<Notice>,
) -> io::Result<()> {
    packet(&mut stream, b'I', caption.as_bytes())?;
    packet(&mut stream, b'L', limit.as_bytes())?;
    // A connection alone does not prove that the child could open a console.
    stream.set_read_timeout(Some(HANDSHAKE))?;
    let mut ack = [0u8; 1];
    stream.read_exact(&mut ack)?;
    if ack[0] != b'K' {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.set_read_timeout(None)?;
    // A short-lived program can finish before the terminal opens. Its
    // output and final status still belong to this terminal.
    let _ = notices.send(Notice::Ready);
    let mut input = stream.try_clone()?;
    let replies = notices.clone();
    let reading = Arc::new(AtomicBool::new(false));
    let allowed = reading.clone();
    let reader = thread::Builder::new()
        .name("terminal-keyboard".into())
        .spawn(move || {
            while let Ok((kind, bytes)) = receive(&mut input) {
                if !allowed.swap(false, Ordering::AcqRel) {
                    break;
                }
                let line = match kind {
                    b'E' if bytes.is_empty() => None,
                    b'T' if bytes.len() <= LINE_LIMIT
                        && !bytes.contains(&b'\n')
                        && !bytes.contains(&b'\r') =>
                    {
                        let Ok(value) = String::from_utf8(bytes) else {
                            break;
                        };
                        Some(value)
                    }
                    _ => break,
                };
                if replies.send(Notice::Line(line)).is_err() {
                    break;
                }
            }
            let _ = replies.send(Notice::Closed);
        })?;
    let result = (|| {
        while let Ok(message) = messages.recv() {
            match message {
                Message::Output(token) => packet(&mut stream, b'O', &token.take())?,
                Message::Read => {
                    reading.store(true, Ordering::Release);
                    packet(&mut stream, b'R', &[])?;
                }
                Message::Finish(text) => return packet(&mut stream, b'F', text.as_bytes()),
            }
        }
        Ok(())
    })();
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let _ = reader.join();
    result
}

fn read_line(input: &mut impl BufRead, limit: &str) -> io::Result<Option<String>> {
    loop {
        let mut data = Vec::new();
        if input
            .by_ref()
            .take((LINE_LIMIT + 3) as u64)
            .read_until(b'\n', &mut data)?
            == 0
        {
            return Ok(None);
        }
        if data.ends_with(b"\n") {
            data.pop();
            if data.ends_with(b"\r") {
                data.pop();
            }
        } else if data.len() > LINE_LIMIT {
            input.skip_until(b'\n')?;
        }
        if data == [0x1a] || data == [4] {
            return Ok(None);
        }
        if data.len() <= LINE_LIMIT
            && !data.contains(&b'\r')
            && let Ok(line) = String::from_utf8(data)
        {
            return Ok(Some(line));
        }
        writeln!(io::stdout().lock(), "{limit}")?;
    }
}

// Protocol frames can split a scalar. Preserve an incomplete suffix until
// the following write and keep output from sending terminal control commands.
#[derive(Default)]
struct Display(Vec<u8>);

impl Display {
    fn write(&mut self, out: &mut impl Write, data: &[u8], last: bool) -> io::Result<()> {
        self.0.extend_from_slice(data);
        let mut n = self.0.len();
        if !last {
            let mut tail = self.0.as_slice();
            while let Err(error) = std::str::from_utf8(tail) {
                if let Some(len) = error.error_len() {
                    tail = &tail[error.valid_up_to() + len..];
                } else {
                    n -= tail.len() - error.valid_up_to();
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&self.0[..n]);
        let safe: String = text
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\t' | '\r' | '\n'))
            .collect();
        out.write_all(safe.as_bytes())?;
        out.flush()?;
        self.0.drain(..n);
        Ok(())
    }
}

pub(crate) fn run(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let invalid = io::ErrorKind::InvalidInput;
    let port = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u16>().ok())
        .ok_or(invalid)?;
    let secret = desktop::secret(&mut args).ok_or(invalid)?;
    if args.next().is_some() || secret.len() != 64 || !secret.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(invalid.into());
    }
    let mut stream = local::open(&secret, port)?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.set_read_timeout(Some(HANDSHAKE))?;
    stream.write_all(secret.as_bytes())?;
    let mut version = [0u8; VERSION.len()];
    stream.read_exact(&mut version)?;
    if version != VERSION {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.set_read_timeout(None)?;
    #[cfg(windows)]
    let (input_handle, _output_handle) = desktop::prepare()?;
    #[cfg(not(windows))]
    desktop::prepare()?;
    let mut display = Display::default();
    let (kind, intro) = receive(&mut stream)?;
    let (label, limit) = receive(&mut stream)?;
    if kind != b'I' || label != b'L' {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let limit = String::from_utf8(limit).map_err(|_| invalid)?;
    display.write(&mut io::stdout().lock(), &intro, true)?;
    println!();
    io::stdout().flush()?;
    stream.write_all(b"K")?;
    let mut writer = stream.try_clone()?;
    let (wake, read) = mpsc::sync_channel::<()>(1);
    let done = Arc::new(AtomicBool::new(false));
    let exiting = done.clone();
    let keyboard = thread::Builder::new()
        .name("terminal-read".into())
        .spawn(move || {
            // The owner of CONIN$ must outlive its blocking ReadConsoleW.
            // Closing that handle from the socket thread can block Stop.
            #[cfg(windows)]
            let _input_handle = input_handle;
            let mut stdin = io::stdin().lock();
            while read.recv().is_ok() {
                let line = read_line(&mut stdin, &limit);
                if exiting.load(Ordering::Acquire) {
                    break;
                }
                let result = match line {
                    Ok(Some(line)) => packet(&mut writer, b'T', line.as_bytes()),
                    Ok(None) => packet(&mut writer, b'E', &[]),
                    Err(_) => break,
                };
                if result.is_err() {
                    break;
                }
            }
            let _ = writer.shutdown(std::net::Shutdown::Write);
        })?;
    while let Ok((kind, data)) = receive(&mut stream) {
        match kind {
            b'O' => display.write(&mut io::stdout().lock(), &data, false)?,
            b'R' if data.is_empty() => wake.try_send(()).map_err(|_| invalid)?,
            b'F' => {
                display.write(&mut io::stdout().lock(), &[], true)?;
                println!();
                display.write(&mut io::stdout().lock(), &data, true)?;
                println!();
                done.store(true, Ordering::Release);
                let _ = wake.try_send(());
                let _ = keyboard.join();
                return Ok(());
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    // Stop/disconnect terminates this helper even with a blocking console read.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    #[ignore = "private ConPTY stdin/stdout and a live Studio listener"]
    fn console_subsystem() {
        // A PE GUI image creates its own console and cannot inherit ConPTY.
        // Use the console-subsystem test executable with the same entry point.
        run([std::env::var_os("LITRITY_STUDIO_TEST_PORT").unwrap()].into_iter()).unwrap();
    }

    #[test]
    #[ignore = "desktop terminal and the release Studio executable"]
    fn desktop_connection() {
        assert!(std::env::var_os("LITRITY_STUDIO_TERMINAL_EXE").is_some());
        assert!(std::env::var_os("LITRITY_STUDIO_PTY_DRIVER").is_none());
        let mut bridge =
            Bridge::launch("Litrity Studio · 한글 연결 검사".into(), "limit".into()).unwrap();
        let start = Instant::now();
        loop {
            match bridge.next() {
                Some(Notice::Ready) => break,
                None if start.elapsed() < HANDSHAKE + Duration::from_secs(1) => {
                    thread::sleep(Duration::from_millis(25))
                }
                _ => panic!("terminal was not ready"),
            }
        }
        bridge.output("연결을 확인했습니다.\n".as_bytes());
        bridge.read_line();
        thread::sleep(Duration::from_millis(360));
        assert!(bridge.next().is_none());
        let exited = bridge.exited.take().unwrap();
        drop(bridge);
        assert_eq!(exited.recv_timeout(Duration::from_secs(5)), Ok(true));
        println!("PASS desktop terminal acknowledged text, read, and exited cleanly on Stop");
    }

    #[test]
    fn console_preserves_split_utf8_and_ignores_terminal_controls() {
        let raw = "한글 🌿\r\n\x1b[31m".as_bytes();
        for chunk in 1..=raw.len() {
            let mut rendered = Vec::new();
            let mut display = Display::default();
            for slice in raw.chunks(chunk) {
                display.write(&mut rendered, slice, false).unwrap();
            }
            display.write(&mut rendered, &[], true).unwrap();
            assert_eq!(rendered, "한글 🌿\r\n[31m".as_bytes());
        }
    }

    #[test]
    fn terminal_input_handles_boundaries_and_literal_empty_lines() {
        let mut text = "가".repeat(LINE_LIMIT / 3 + 2);
        text.push_str("\n  한글  \r\n\n");
        let mut source = text.as_bytes();
        assert_eq!(
            read_line(&mut source, "limit").unwrap().as_deref(),
            Some("  한글  ")
        );
        assert_eq!(
            read_line(&mut source, "limit").unwrap().as_deref(),
            Some("")
        );
        assert!(read_line(&mut source, "limit").unwrap().is_none());
        let mut frame = Vec::new();
        packet(&mut frame, b'T', "기록".as_bytes()).unwrap();
        assert_eq!(
            receive(&mut frame.as_slice()).unwrap(),
            (b'T', "기록".as_bytes().to_vec())
        );
        assert!(receive(&mut [b'T', 255, 255, 255, 255].as_slice()).is_err());
    }
}
