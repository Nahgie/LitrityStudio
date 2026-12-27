//! A separate host owns the debuggee. Closing Studio releases the controller
//! and resumes execution. Only an explicit termination ends a hosted process.
use super::{Build, Client, Event, Target, runner, wire};
use crate::project::{Profile, Selection};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
pub(crate) mod local;
use local::Stream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const TICK: Duration = Duration::from_millis(12);
const FRAME_LIMIT: usize = 1024 * 1024;

#[derive(Clone)]
pub struct Process {
    pub pid: u32,
    host: u32,
    pub target: Target,
    pub profile: Profile,
    pub project: PathBuf,
    port: u16,
    secret: String,
}

pub fn parse_backend(value: &str) -> Option<Target> {
    Target::parse(value)
}

fn registry(app: &Path, create: bool) -> io::Result<PathBuf> {
    let app = app.canonicalize()?;
    let dir = app.join("debug-sessions");
    if create {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut private = builder;
            private.mode(0o700);
            private
        };
        if let Err(err) = builder.create(&dir)
            && err.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(err);
        }
    }
    if !dir.symlink_metadata()?.is_dir() || dir.canonicalize()? != dir {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::fs::PermissionsExt;
        if dir.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(dir)
}

struct Registration {
    path: PathBuf,
    _lease: File,
}

impl Registration {
    fn publish(
        app: &Path,
        project: &Path,
        choice: Selection,
        pid: u32,
        port: u16,
        key: &str,
    ) -> io::Result<Self> {
        let dir = registry(app, true)?;
        let path = dir.join(format!("{pid}-{}-{port}.json", std::process::id()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut lease = options.open(&path)?;
        let entry = json!({"pid":pid,"host":std::process::id(),"port":port,"target":choice.target.name(),"profile":choice.profile.name(),"project":project,"key":key});
        lease.write_all(entry.to_string().as_bytes())?;
        lease.lock_shared()?;
        Ok(Self {
            path,
            _lease: lease,
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn read_process(path: &Path, root: &Path) -> Option<Process> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 32768 || path.extension()? != "json" {
        return None;
    }
    let file = OpenOptions::new().read(true).write(true).open(path).ok()?;
    // A crashed host leaves no live lease. Ignore its descriptor.
    if !matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
        return None;
    }
    let data: Value = serde_json::from_reader(BufReader::new(file.take(32768))).ok()?;
    let project = PathBuf::from(data["project"].as_str()?);
    let secret = data["key"].as_str()?;
    if secret.len() != 64
        || !secret.bytes().all(|b| b.is_ascii_hexdigit())
        || !project.is_absolute()
        || !project.starts_with(root)
        || !project.is_file()
        || project.canonicalize().ok()? != project
    {
        return None;
    }
    Some(Process {
        pid: data["pid"].as_u64()?.try_into().ok()?,
        host: data["host"].as_u64()?.try_into().ok()?,
        port: data["port"].as_u64()?.try_into().ok()?,
        project,
        secret: secret.to_owned(),
        target: parse_backend(data["target"].as_str()?)?,
        profile: Profile::parse(data["profile"].as_str().unwrap_or("debug"))?,
    })
}

pub fn discover(app: &Path, root: &Path) -> io::Result<Vec<Process>> {
    let dir = match registry(app, false) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let root = root.canonicalize()?;
    let mut list: Vec<_> = dir
        .read_dir()?
        .flatten()
        .filter_map(|entry| read_process(&entry.path(), &root))
        .collect();
    list.sort_by_key(|p| p.pid);
    Ok(list)
}

pub enum Launch {
    Build(Build),
    Ready(Vec<Process>),
    Exited(i32),
}

pub fn launch(
    project: &Path,
    selection: Selection,
) -> io::Result<async_channel::Receiver<io::Result<Launch>>> {
    launch_with(std::env::current_exe()?, project, selection)
}

// The private host does its own compilation. Report only its build over a
// dedicated pipe. The program's streams and attach protocol stay independent.
// The reader reuses the existing startup thread and stops at the product path.
fn write_build(message: &Build) {
    let record = match message {
        Build::Step(key) => json!({"phase":key}),
        Build::Product(path) => json!({"product":path}),
        Build::Lines(text) => json!({"text":text}),
        Build::Truncated => json!({"truncated":true}),
    };
    let _ = writeln!(io::stderr().lock(), "{record}");
}

fn read_build(pipe: impl Read, send: &async_channel::Sender<io::Result<Launch>>) {
    // A host sends translation keys instead of rendered text. Only accept
    // known phases from this private pipe, never infer them from tool output.
    const PHASES: &[&str] = &[
        "build_configure",
        "build_compile",
        "profile_compiler",
        "command_invalid",
        "command_quote",
        "command_placeholder",
        "command_output",
        "command_shell",
        "command_tool",
        "command_long",
        "command_compiler",
        "command_prepare",
        "command_run",
        "command_missing",
        "command_product",
    ];
    let mut reader = BufReader::new(pipe);
    while let Ok(bytes) = line(&mut reader) {
        let event = match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if v["phase"].is_string() => {
                let phase = v["phase"].as_str().unwrap();
                match PHASES.iter().find(|&&key| key == phase) {
                    Some(key) => Build::Step(key),
                    None => Build::Lines(phase.to_owned()),
                }
            }
            Ok(v) if v["truncated"] == true => Build::Truncated,
            Ok(v) if v["product"].is_string() => {
                Build::Product(v["product"].as_str().unwrap().into())
            }
            Ok(v) if v["text"].is_string() => Build::Lines(v["text"].as_str().unwrap().to_owned()),
            // Startup errors may precede the first serialized event.
            _ => Build::Lines(String::from_utf8_lossy(&bytes).into_owned()),
        };
        let complete = matches!(event, Build::Product(_));
        if send.send_blocking(Ok(Launch::Build(event))).is_err() || complete {
            break;
        }
    }
}

fn launch_with(
    exe: PathBuf,
    project: &Path,
    choice: impl Into<Selection>,
) -> io::Result<async_channel::Receiver<io::Result<Launch>>> {
    let choice = choice.into();
    let target = choice.target;
    let app = exe.parent().ok_or(io::ErrorKind::InvalidInput)?.to_owned();
    let root = project
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_owned();
    let mut cmd = std::process::Command::new(exe);
    let report = target == Target::Native;
    cmd.arg(if report {
        "--debug-host-report"
    } else {
        "--debug-host"
    })
    .arg(target.name())
    .arg(project);
    if choice.profile == Profile::Release {
        cmd.arg("release");
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(if report {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let (send, receive) = async_channel::bounded(2);
    let mut child = cmd.spawn()?;
    thread::Builder::new()
        .name("studio-host-wait".into())
        .spawn(move || {
            if let Some(pipe) = child.stderr.take() {
                read_build(pipe, &send);
            }
            // Readiness comes from a live lease after the compiler has finished,
            // never from spawn success or from a previous run of the same file.
            let outcome = (|| loop {
                thread::sleep(Duration::from_millis(160));
                if let Some(status) = child.try_wait()? {
                    return Ok(Launch::Exited(status.code().unwrap_or(-1)));
                }
                let targets = discover(&app, &root)?;
                if targets.iter().any(|p| p.host == child.id()) {
                    return Ok(Launch::Ready(targets));
                }
            })();
            let ready = matches!(outcome, Ok(Launch::Ready(_)));
            let _ = send.send_blocking(outcome);
            let status = child.wait();
            if ready {
                let _ = send.send_blocking(
                    status.map(|status| Launch::Exited(status.code().unwrap_or(-1))),
                );
            }
        })?;
    Ok(receive)
}

fn line(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader
        .take((FRAME_LIMIT + 1) as u64)
        .read_until(b'\n', &mut buf)?;
    if buf.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if buf.len() > FRAME_LIMIT || buf.pop() != Some(b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(buf)
}

fn claim(process: &Process) -> io::Result<Peer> {
    // Closing and reconnecting in the same frame can put the new handshake
    // ahead of the previous socket's final bytes. Busy never evicts an owner.
    for delay in [0, 40, 120] {
        if delay != 0 {
            thread::sleep(Duration::from_millis(delay));
        }
        let mut stream = local::open(&process.secret, process.port)?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
        stream.write_all(format!("studio {}\n", process.secret).as_bytes())?;
        let mut reader = BufReader::new(stream);
        match line(&mut reader)?.as_slice() {
            b"ok" => {}
            b"busy" => continue,
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        }
        // The first stop can be coalesced with the handshake.
        let pending = reader.buffer().to_vec();
        return Peer::new(reader.into_inner(), pending);
    }
    Err(io::ErrorKind::ResourceBusy.into())
}

// A single owner for the stream keeps release, socket shutdown and receiving
// the next pause ordered, including on platforms that duplicate socket handles.
fn connection(
    process: Process,
    input: mpsc::Receiver<Option<String>>,
    events: &mpsc::SyncSender<Event>,
) -> io::Result<()> {
    let mut peer = claim(&process)?;
    loop {
        let mut idle = true;
        if let Some(packets) = peer.receive(FRAME_LIMIT)? {
            idle = false;
            for packet in packets
                .split(|byte| *byte == b'\n')
                .filter(|part| !part.is_empty())
            {
                let packet = packet.strip_suffix(b"\r").unwrap_or(packet);
                let event = if let Some(bytes) = packet.strip_prefix(b"output ") {
                    Event::Output(serde_json::from_slice(bytes)?)
                } else if packet == b"truncated" {
                    Event::Truncated
                } else if let Some(code) = packet.strip_prefix(b"exit ") {
                    let code = serde_json::from_slice(code)?;
                    let _ = events.send(Event::Finished(code));
                    return Ok(());
                } else {
                    wire::event(packet).ok_or(io::ErrorKind::InvalidData)?
                };
                // The UI can close its event receiver with a final command
                // still queued. Do not lose an explicit stop to an unread watch.
                let _ = events.send(event);
            }
        }
        match input.recv_timeout(if idle { TICK } else { Duration::ZERO }) {
            Ok(Some(payload)) => {
                peer.write(payload.as_bytes())?;
                if payload == "terminate\n" {
                    // Let the host read the stop before closing over in-flight
                    // responses. A reset here could be treated as a detach.
                    peer.finish();
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            _ => {
                // EOF still detaches a crashed client. A normal client also
                // tells the host to release ownership explicitly.
                peer.write(b"detach\n")?;
                return Ok(());
            }
        }
    }
}

pub fn connect(process: Process) -> io::Result<Client> {
    let (control, input) = mpsc::channel();
    let (output, events) = mpsc::sync_channel(32);
    thread::Builder::new()
        .name("studio-attach".into())
        .spawn(move || {
            if let Err(err) = connection(process, input, &output) {
                let _ = output.send(Event::AttachFailed(err.kind()));
            }
        })?;
    Ok(Client {
        control,
        events,
        process: runner::Process::default(),
        stdin: super::input::InputPort::default(),
        attached: true,
    })
}

struct Peer {
    stream: Stream,
    pending: Vec<u8>,
}

impl Peer {
    fn new(stream: Stream, pending: Vec<u8>) -> io::Result<Self> {
        stream.set_read_timeout(None)?;
        stream.set_nonblocking(true)?;
        Ok(Self { stream, pending })
    }

    fn accept(mut stream: Stream, secret: &str) -> io::Result<Self> {
        stream.set_nonblocking(false)?;
        local::prepare(&stream)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut hello = [0; 72];
        stream.read_exact(&mut hello)?;
        if hello.as_slice() != format!("studio {secret}\n").as_bytes() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Self::new(stream, Vec::new())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        // Large snapshots may span several socket buffers. Block only on
        // the dedicated I/O thread with a finite write timeout.
        self.stream.set_nonblocking(false)?;
        self.stream.write_all(bytes)?;
        self.stream.set_nonblocking(true)
    }

    fn finish(mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut bytes = [0u8; 8192];
        if self.stream.set_nonblocking(false).is_ok() {
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                if self.stream.set_read_timeout(Some(left)).is_err()
                    || matches!(self.stream.read(&mut bytes), Ok(0) | Err(_))
                {
                    break;
                }
            }
        }
    }

    fn receive(&mut self, limit: usize) -> io::Result<Option<Vec<u8>>> {
        // Do not discard a partial final line when several packets coalesce.
        let mut last = self.pending.iter().rposition(|b| *b == b'\n');
        if last.is_none() {
            let mut bytes = [0u8; 16384];
            let size = match self.stream.read(&mut bytes) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            };
            last = bytes[..size]
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|i| self.pending.len() + i);
            self.pending.extend_from_slice(&bytes[..size]);
        }
        let Some(last) = last else {
            if self.pending.len() >= limit {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(None);
        };
        let tail = self.pending.split_off(last + 1);
        let complete = std::mem::replace(&mut self.pending, tail);
        if complete
            .split_inclusive(|b| *b == b'\n')
            .any(|line| line.len() > limit)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(complete))
    }

    fn commands(&mut self) -> io::Result<Vec<String>> {
        let Some(data) = self.receive(65536)? else {
            return Ok(Vec::new());
        };
        Ok(std::str::from_utf8(&data)
            .map_err(|_| io::ErrorKind::InvalidData)?
            .lines()
            .map(str::to_owned)
            .collect())
    }
}

struct Relay {
    child: Client,
    peer: Option<Peer>,
    paused: bool,
    reading: bool,
    interrupt: bool,
    clear: bool,
}

impl Relay {
    fn detach(&mut self) -> io::Result<()> {
        self.peer = None;
        self.interrupt = false;
        if self.reading {
            self.reading = false;
            self.child.send("eof\n".into())?;
        }
        if self.paused {
            self.paused = false;
            self.clear = false;
            self.child.send("clear\ncontinue\n".into())?;
        } else {
            self.clear = true;
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(peer) = self.peer.as_mut()
            && peer.write(bytes).is_err()
        {
            self.detach()?;
        }
        Ok(())
    }

    fn controller(&mut self) -> io::Result<()> {
        let Some(peer) = self.peer.as_mut() else {
            return Ok(());
        };
        let Ok(commands) = peer.commands() else {
            return self.detach();
        };
        // More than one command can arrive in a single read. Until the
        // batch reaches the child, detach must still resume a paused child.
        let mut paused = self.paused;
        let mut batch = String::new();
        for command in commands {
            if command == "detach" {
                return self.detach();
            }
            if command == "terminate" {
                self.peer = None;
                self.paused = false;
                self.interrupt = false;
                self.child.stop();
                return Ok(());
            }
            if command == "pause" {
                self.interrupt = !paused;
                continue;
            }
            if self.reading && super::input::valid_reply(&command) {
                self.child.send(command + "\n")?;
                self.reading = false;
                continue;
            }
            if !paused {
                return self.detach();
            }
            if matches!(command.as_str(), "continue" | "into" | "over" | "out") {
                paused = false;
            } else if command != "clear"
                && !["b ", "when ", "focus ", "stack ", "eval "]
                    .iter()
                    .any(|p| command.starts_with(p))
            {
                return self.detach();
            }
            batch.push_str(&command);
            batch.push('\n');
        }
        if !batch.is_empty() {
            self.child.send(batch)?;
            self.paused = paused;
        }
        Ok(())
    }

    fn packet(&mut self, packet: Vec<u8>) -> io::Result<()> {
        if packet.starts_with(b"{\"poll\":true}") {
            let command = if self.clear {
                self.clear = false;
                "free\n"
            } else if self.interrupt {
                self.interrupt = false;
                "pause\n"
            } else {
                "tick\n"
            };
            return self.child.send(command.into());
        }
        if packet.trim_ascii() == br#"{"stdin":true}"# {
            // A detached host has no controlling terminal. Never strand
            // a detached application on a pending console request.
            if self.peer.is_none() {
                return self.child.send("eof\n".into());
            }
            self.reading = true;
            return self.write(&packet);
        }
        if packet.starts_with(b"{\"task\":") {
            self.paused = true;
            self.interrupt = false;
            if self.peer.is_none() {
                return self.detach();
            }
        }
        if self.paused {
            self.write(&packet)?;
        }
        Ok(())
    }
}

// This entry point runs in its own process before GPUI is initialized.
// Each listener is local to this machine and has a fresh random identifier.
pub fn host(app: &Path, project: &Path, choice: Selection, report: bool) -> io::Result<i32> {
    let mut building = report && choice.target == Target::Native;
    let project = project.canonicalize()?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| io::ErrorKind::Other)?;
    let secret: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let (listener, port) = local::bind(&secret)?;
    listener.set_nonblocking(true)?;
    let child = Client::spawn(
        app.to_owned(),
        project.clone(),
        choice,
        "host\ncontinue\n".into(),
        true,
    )?;
    let mut registration = None;
    let mut relay = Relay {
        child,
        peer: None,
        paused: false,
        reading: false,
        interrupt: false,
        clear: false,
    };
    loop {
        // Consume a disconnect before accepting a replacement controller.
        relay.controller()?;
        if registration.is_some() {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Ok(mut peer) = Peer::accept(stream, &secret) {
                        // The previous controller may have released its lease
                        // during the incoming handshake.
                        relay.controller()?;
                        if relay.peer.is_some() {
                            let _ = peer.write(b"busy\n");
                        } else if peer.write(b"ok\n").is_ok() {
                            relay.peer = Some(peer);
                            relay.interrupt = true;
                        }
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(err),
            }
        }
        match relay.child.events.recv_timeout(TICK).map(Event::resolve) {
            Ok(Event::HostReady(pid)) => {
                registration = Some(Registration::publish(
                    app, &project, choice, pid, port, &secret,
                )?);
            }
            Ok(Event::Packet(data)) => relay.packet(data)?,
            Ok(Event::Build(event)) if building => {
                write_build(&event);
                if matches!(event, Build::Product(_)) {
                    building = false;
                }
            }
            Ok(Event::Output(data)) if building => {
                write_build(&Build::Lines(String::from_utf8_lossy(&data).into_owned()));
            }
            Ok(Event::Truncated) if building => write_build(&Build::Truncated),
            Ok(Event::Output(data)) => {
                let _ = io::stdout().write_all(&data);
                if relay.peer.is_some() {
                    relay
                        .write(format!("output {}\n", serde_json::to_string(&data)?).as_bytes())?;
                }
            }
            Ok(Event::Truncated) => relay.write(b"truncated\n")?,
            Ok(Event::Finished(code)) => {
                relay.write(format!("exit {code}\n").as_bytes())?;
                return Ok(code);
            }
            Ok(Event::Build(_) | Event::Building | Event::Running)
            | Err(RecvTimeoutError::Timeout) => {}
            Ok(Event::Stopped) => return Ok(0),
            Ok(Event::Failure(err)) => return Err(io::Error::other(err)),
            Ok(Event::BuildBusy) => return Err(io::ErrorKind::WouldBlock.into()),
            _ => return Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::{Action, Points};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    #[test]
    #[ignore = "needs the Studio application and VM"]
    fn host_lifecycle() {
        let tools = PathBuf::from(std::env::var_os("LITRITY_STUDIO_TEST_TOOLS").unwrap());
        let exe = tools.join(format!("LitrityStudio{}", std::env::consts::EXE_SUFFIX));
        for limit in [0, 2_000_000] {
            let folder = crate::files::test_folder("host-life");
            let file = folder.join("main.lits");
            fs::write(&file,format!("entry fn main() -> i32\n    local counter:i32 = 0;\n    while (counter < {limit})\n        counter += 1;\n    while end\n    return 0;\nmain end\n")).unwrap();
            let notices = launch_with(exe.clone(), &file, Target::Vm).unwrap();
            let mut ready = false;
            loop {
                match notices.recv_blocking().expect("lost host exit").unwrap() {
                    Launch::Build(_) => panic!("VM host requested a native build"),
                    Launch::Ready(targets) => {
                        assert!(targets.iter().any(|target| target.project == file));
                        assert!(!ready);
                        ready = true;
                    }
                    Launch::Exited(status) => {
                        assert_eq!(status, 0);
                        assert!(discover(&tools, &folder).unwrap().is_empty());
                        break;
                    }
                }
            }
            if limit != 0 {
                assert!(ready);
            }
            println!("PASS host exit, observed ready={ready} for limit={limit}");
        }
    }

    #[test]
    #[ignore = "needs the Studio application and native compilation tools"]
    fn native_host_build() {
        let tools = PathBuf::from(std::env::var_os("LITRITY_STUDIO_TEST_TOOLS").unwrap());
        let exe = tools.join(format!("LitrityStudio{}", std::env::consts::EXE_SUFFIX));
        let file = crate::files::test_folder("host-build").join("main.lits");
        for success in [true, false] {
            let body = if success {
                "entry fn main() -> i32\n    io.println(\"program-only\");\n    return 0;\nmain end\n"
            } else {
                "not_valid ;\n"
            };
            fs::write(&file, body).unwrap();
            let notices = launch_with(exe.clone(), &file, Target::Native).unwrap();
            let mut product = false;
            let mut log = String::new();
            loop {
                match notices
                    .recv_blocking()
                    .expect("missing native exit")
                    .unwrap()
                {
                    Launch::Build(Build::Lines(lines)) => log.push_str(&lines),
                    Launch::Build(Build::Product(path)) => {
                        assert!(path.is_absolute() && path.is_file());
                        product = true;
                    }
                    Launch::Build(Build::Step(_)) | Launch::Ready(_) => {}
                    Launch::Build(Build::Truncated) => panic!("short build was truncated"),
                    Launch::Exited(code) => {
                        assert_eq!(code == 0, success, "{log}");
                        assert_eq!(product, success);
                        assert!(!log.contains("program-only"), "{log}");
                        if !success {
                            assert!(log.contains("main.lits:1"), "{log}");
                            assert!(log.contains("unsupported top-level declaration"), "{log}");
                        }
                        break;
                    }
                }
            }
            println!(
                "PASS separate host product={product}, compiler bytes={}, stdout isolated",
                log.len()
            );
        }
    }

    #[test]
    #[ignore = "needs Studio and the compiler with terminalInput"]
    fn attached_input() {
        let tools = PathBuf::from(std::env::var_os("LITRITY_STUDIO_TEST_TOOLS").unwrap());
        let exe = tools.join(format!("LitrityStudio{}", std::env::consts::EXE_SUFFIX));
        let dir = crate::files::test_folder("attach-input");
        let project = dir.join("main.lits");
        fs::write(
            &project,
            r#"entry fn main() -> i32
    local counter:i32 = 0;
    while (counter < 5000000)
        counter += 1;
    while end
    local value:string = "";
    if (!io.tryReadLine(ref(value)))
        return 1;
    if end
    io.println(value);
    if (io.tryReadLine(ref(value)))
        return 2;
    if end
    return 42;
main end
"#,
        )
        .unwrap();
        for target in [Target::Vm, Target::Native] {
            let mut host = Host(
                Command::new(&exe)
                    .arg("--debug-host")
                    .arg(target.name())
                    .arg(&project)
                    .current_dir(&dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let start = Instant::now();
            let process = loop {
                if let Some(p) = discover(&tools, &dir).unwrap().pop() {
                    break p;
                }
                assert!(
                    host.0.try_wait().unwrap().is_none()
                        && start.elapsed() < Duration::from_secs(500)
                );
                thread::sleep(TICK);
            };
            let client = connect(process).unwrap();
            let next = || {
                let start = Instant::now();
                loop {
                    if let Some(event) = client.next() {
                        return event;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(120),
                        "client event timed out"
                    );
                    thread::sleep(TICK);
                }
            };
            assert!(matches!(next(), Event::Paused(_)));
            let points = Points::from([((project.clone(), 10), String::new())]);
            client.resume(&points, Action::Continue, 0).unwrap();
            assert!(matches!(next(), Event::ReadInput));
            client.submit(Some("한글 입력")).unwrap();
            assert!(client.submit(Some("continue")).is_err());
            let Event::Paused(p) = next() else {
                panic!("missing input breakpoint")
            };
            assert_eq!(p.frames[0].line, 10);
            assert!(
                p.frames[0]
                    .locals
                    .iter()
                    .any(|v| v.name == "value" && v.value.contains("한글 입력"))
            );
            client.resume(&Points::new(), Action::Continue, 0).unwrap();
            let mut output = Vec::new();
            let mut reading = false;
            while !reading || output.is_empty() {
                match next() {
                    Event::Output(bytes) => output.extend(bytes),
                    Event::ReadInput => reading = true,
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(String::from_utf8(output).unwrap().trim_end(), "한글 입력");
            drop(client);
            let start = Instant::now();
            while host.0.try_wait().unwrap().is_none() {
                assert!(start.elapsed() < Duration::from_secs(20), "orphaned host");
                thread::sleep(TICK);
            }
            assert_eq!(host.0.wait().unwrap().code(), Some(42));
            assert!(discover(&tools, &dir).unwrap().is_empty());
            println!(
                "PASS {target:?} input through attached host, stopped with Korean local, detached at read -> EOF"
            );
        }
    }

    fn counter(client: &Client, phase: &str) -> u64 {
        let event = client.events.recv_timeout(Duration::from_secs(20)).unwrap();
        let Event::Paused(pause) = event else {
            panic!("{phase}: expected pause, received {event:?}")
        };
        client.evaluate(42, pause.task, 0, 0, "counter").unwrap();
        let event = client.events.recv_timeout(Duration::from_secs(20)).unwrap();
        let Event::Evaluated(value) = event else {
            panic!("expected watch, received {event:?}")
        };
        assert_eq!(value.request, 42);
        value.value.unwrap().value.parse().unwrap()
    }

    #[test]
    #[ignore = "needs a built Studio and debugger"]
    fn connect_and_resume() {
        let tools = PathBuf::from(std::env::var_os("LITRITY_STUDIO_TEST_TOOLS").unwrap());
        let target = if std::env::var_os("LITRITY_STUDIO_TEST_NATIVE").is_some() {
            Target::Native
        } else {
            Target::Vm
        };
        let dir = crate::files::test_folder("debug-client");
        let project = dir.join("main.lits");
        fs::write(&project,"entry fn main() -> i32\n    local counter:i32 = 0;\n    while (counter < 2000000000)\n        counter += 1;\n    while end\n    return 0;\nmain end\n").unwrap();
        let path = tools.join(format!("LitrityStudio{}", std::env::consts::EXE_SUFFIX));
        let mut host = Host(
            Command::new(path)
                .arg("--debug-host")
                .arg(target.name())
                .arg(&project)
                .current_dir(&dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(600);
        let process = loop {
            if let Some(entry) = discover(&tools, &dir).unwrap().pop() {
                break entry;
            }
            assert!(
                Instant::now() < deadline && host.0.try_wait().unwrap().is_none(),
                "host did not register"
            );
            thread::sleep(Duration::from_millis(60));
        };
        assert_eq!(process.target, target);
        assert_eq!(process.project, project);
        assert!(
            discover(&tools, &tools)
                .unwrap()
                .iter()
                .all(|p| p.pid != process.pid)
        );
        let first = connect(process.clone()).unwrap();
        let a = counter(&first, "first connection");
        let points = Points::from([((project.clone(), 4), format!("counter > {a}"))]);
        first.resume(&points, Action::Continue, 0).unwrap();
        let b = counter(&first, "conditional stop");
        let busy = connect(process.clone()).unwrap();
        assert!(matches!(
            busy.events.recv_timeout(Duration::from_secs(15)).unwrap(),
            Event::AttachFailed(io::ErrorKind::ResourceBusy)
        ));
        assert!(b > a);
        drop(first);
        thread::sleep(Duration::from_millis(350));
        assert!(host.0.try_wait().unwrap().is_none());
        let second = connect(process.clone()).unwrap();
        let c = counter(&second, "reconnect");
        assert!(c > b);
        second.resume(&Points::new(), Action::Continue, 0).unwrap();
        thread::sleep(Duration::from_millis(180));
        second.pause().unwrap();
        let d = counter(&second, "pause running");
        assert!(d > c);
        let mut owner = second;
        for index in 0..6 {
            if index % 2 == 1 {
                owner.resume(&Points::new(), Action::Continue, 0).unwrap();
            }
            drop(owner);
            owner = connect(process.clone()).unwrap();
            assert!(counter(&owner, "immediate reattach") >= d);
        }
        // Detach and resume can coalesce in one transport read. The next
        // controller must always be able to stop and inspect the same PID.
        drop(owner);
        let mut raw = claim(&process).unwrap();
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(packet) = raw.receive(FRAME_LIMIT).unwrap()
                && packet.starts_with(b"{\"task\":")
            {
                break;
            }
            assert!(Instant::now() < limit, "raw controller did not pause");
            thread::sleep(TICK);
        }
        raw.write(b"clear\ncontinue\ndetach\n").unwrap();
        drop(raw);
        let owner = connect(process.clone()).unwrap();
        assert!(counter(&owner, "resume and detach") >= d);
        for id in 100..140 {
            owner.evaluate(id, 1, 0, 0, "counter").unwrap();
        }
        owner.terminate();
        drop(owner);
        let end = Instant::now() + Duration::from_secs(20);
        while host.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "explicit termination lost");
            thread::sleep(Duration::from_millis(40));
        }
        assert!(host.0.try_wait().unwrap().unwrap().success());
        assert!(discover(&tools, &dir).unwrap().is_empty());
        println!(
            "PASS {target:?} PID {}, counters {a} {b} {c} {d}",
            process.pid
        );
    }
}
