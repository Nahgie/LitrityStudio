//! Lines from the UI or a terminal never enter the debugger command grammar.
//! A debuggee must have requested exactly one line before we encode a reply.
use super::Client;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};

pub(crate) const LINE_LIMIT: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct InputPort {
    writer: Option<SyncSender<Option<String>>>,
    requested: AtomicBool,
    closed: AtomicBool,
}

impl InputPort {
    pub(super) fn program(writer: SyncSender<Option<String>>) -> Self {
        Self {
            writer: Some(writer),
            ..Self::default()
        }
    }

    pub(super) fn request(&self) {
        self.requested.store(true, Ordering::Release);
    }
}

fn packet(line: Option<&str>) -> String {
    let Some(line) = line else {
        return "eof\n".into();
    };
    const HEX: &[u8] = b"0123456789abcdef";
    let mut data = String::with_capacity(line.len() * 2 + 7);
    data.push_str("input ");
    for byte in line.bytes() {
        data.push(HEX[usize::from(byte >> 4)] as char);
        data.push(HEX[usize::from(byte & 15)] as char);
    }
    data.push('\n');
    data
}

pub(super) fn valid_reply(text: &str) -> bool {
    text == "eof"
        || text.strip_prefix("input ").is_some_and(|s| {
            s.len() <= LINE_LIMIT * 2
                && s.len().is_multiple_of(2)
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

impl Client {
    pub fn submit(&self, line: Option<&str>) -> io::Result<()> {
        if line.is_some_and(|s| s.len() > LINE_LIMIT || s.contains(['\r', '\n'])) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.stdin.closed.load(Ordering::Acquire) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if let Some(writer) = &self.stdin.writer {
            writer
                .try_send(line.map(|s| format!("{s}\n")))
                .map_err(|error| match error {
                    TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                    TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
                })?;
        } else {
            if !self.stdin.requested.swap(false, Ordering::AcqRel) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.send(packet(line))?;
        }
        if line.is_none() {
            self.stdin.closed.store(true, Ordering::Release);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_data_even_when_it_looks_like_control() {
        assert_eq!(packet(Some("")), "input \n");
        assert_eq!(packet(None), "eof\n");
        assert_eq!(packet(Some("한글")), "input ed959ceab880\n");
        for text in [
            "continue",
            "clear\nb 1 파일",
            "eof",
            "pause",
            "@lit:{\"poll\":true}",
        ] {
            let encoded = packet(Some(text));
            assert_eq!(encoded.lines().count(), 1);
            assert!(valid_reply(encoded.strip_suffix('\n').unwrap()));
        }
        assert!(valid_reply("eof"));
        for invalid in [
            "continue",
            "input 1",
            "input 1g",
            "input 00\ncontinue",
            " input ff",
        ] {
            assert!(!valid_reply(invalid));
        }
        assert!(!valid_reply(&format!(
            "input {}",
            "aa".repeat(LINE_LIMIT + 1)
        )));
    }
}
