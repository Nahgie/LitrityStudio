//! One lazy child per active workspace. Separate bounded pipes keep a blocked
//! tool from stalling either the editor thread or the worker's watchdog.
use super::worker::Command;
use crate::core_tools::{Fault, Tools};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;

const MAX_RECORD: usize = 8 * 1024 * 1024;
type Tx = SyncSender<Command>;

pub(super) struct Process {
    child: Child,
    outgoing: SyncSender<Vec<u8>>,
}

impl Drop for Process {
    fn drop(&mut self) {
        // This is only run on the worker. An unresponsive stdin reader must
        // never postpone disposal of a replaced or closed workspace.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn record<R: BufRead>(reader: &mut R, storage: &mut Vec<u8>) -> io::Result<Value> {
    storage.clear();
    reader
        .take((MAX_RECORD + 2) as u64)
        .read_until(b'\n', storage)?;
    if storage.pop() != Some(b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if storage.last() == Some(&b'\r') {
        storage.pop();
    }
    if storage.len() > MAX_RECORD {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(storage)?)
}

fn receive(input: impl Read, tx: &Tx, serial: u64) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    let mut storage = Vec::new();
    loop {
        let value = record(&mut reader, &mut storage)?;
        if tx.send(Command::Message(serial, value)).is_err() {
            return Ok(());
        }
        if storage.capacity() > 256 * 1024 {
            storage = Vec::new();
        }
    }
}

fn command(tools: &Tools) -> std::process::Command {
    let mut cmd = std::process::Command::new(&tools.engine);
    tools
        .mode(&mut cmd, "analyze")
        .current_dir(crate::debugger::project_cwd(
            tools.engine.parent().expect("absolute tool path"),
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

impl Process {
    pub fn start(tools: &Tools, tx: &Tx, serial: u64) -> io::Result<Self> {
        let (outgoing, rx) = sync_channel::<Vec<u8>>(96);
        let mut process = Self {
            child: command(tools).spawn()?,
            outgoing,
        };
        let mut stdin: ChildStdin = process
            .child
            .stdin
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        let report = tx.clone();
        thread::Builder::new()
            .name("studio-core-input".into())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if stdin.write_all(&bytes).is_err() {
                        let _ = report.send(Command::Lost(serial));
                        break;
                    }
                }
            })?;
        let tx = tx.clone();
        thread::Builder::new()
            .name("studio-core-output".into())
            .spawn(move || {
                if receive(stdout, &tx, serial).is_err() {
                    let _ = tx.send(Command::Lost(serial));
                }
            })?;
        Ok(process)
    }

    pub fn send(&self, method: &str, params: Value, id: Option<u64>) -> Result<(), Fault> {
        let mut v = json!({"jsonrpc":"2.0","method":method});
        v["params"] = params;
        if let Some(id) = id {
            v["id"] = Value::from(id);
        }
        let mut bytes = serde_json::to_vec(&v).map_err(|_| Fault::Invalid)?;
        if bytes.len() > MAX_RECORD {
            return Err(Fault::Limit);
        }
        bytes.push(b'\n');
        self.outgoing
            .try_send(bytes)
            .map_err(|_| Fault::Disconnected)
    }
}

#[cfg(test)]
mod tests {
    use super::record;
    #[test]
    fn records_are_bounded_and_require_a_terminator() {
        let mut data = Vec::new();
        assert_eq!(
            record(&mut b"{\"id\":5}\r\n".as_slice(), &mut data).unwrap()["id"],
            5
        );
        for bytes in [&b"{}"[..], b"\n", b"[\xff]\n", b"{}{}\n"] {
            assert!(record(&mut &bytes[..], &mut data).is_err());
        }
    }
}
