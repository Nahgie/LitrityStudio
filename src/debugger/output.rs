//! A bounded tail for program output. A prompt must remain visible even
//! after a noisy program has printed more than one screen of text.
use super::{Event, build_log::LIMIT};
use std::io::{self, Read};
use std::sync::{Arc, Mutex, mpsc::SyncSender};

/// Retain a UTF-8 boundary when dropping the beginning of a long stream.
/// Discard a quarter at a time to amortize moves for single-byte writes.
pub(crate) fn append(tail: &mut Vec<u8>, mut data: &[u8]) -> bool {
    let overflow = (tail.len() + data.len()).saturating_sub(LIMIT);
    if overflow != 0 {
        let retire = overflow.max(LIMIT / 4).min(tail.len());
        tail.drain(..retire);
        data = &data[overflow.saturating_sub(retire)..];
        let continuation = |b: &u8| (b & 0xc0) == 0x80;
        let partial = tail.iter().take_while(|b| continuation(b)).count();
        tail.drain(..partial);
        if tail.is_empty() {
            data = &data[data.iter().take_while(|b| continuation(b)).count()..];
        }
    }
    let needed = tail.len() + data.len();
    if needed > tail.capacity() {
        tail.reserve_exact(needed.next_power_of_two().min(LIMIT) - tail.len());
    }
    tail.extend_from_slice(data);
    overflow != 0
}

/// One outstanding notification per producer. Readers keep draining their
/// pipes while Studio draws or waits for an external terminal to appear.
#[derive(Clone, Default, Debug)]
pub struct Pending(Arc<Mutex<Vec<u8>>>);

impl Pending {
    pub(crate) fn push(&self, data: &[u8]) -> Option<Self> {
        let mut tail = self.0.lock().unwrap();
        let empty = tail.is_empty();
        append(&mut tail, data);
        (empty && !tail.is_empty()).then(|| self.clone())
    }

    pub(crate) fn take(self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl Event {
    pub(super) fn resolve(self) -> Self {
        match self {
            Event::Pending(data) => Self::Output(data.take()),
            other => other,
        }
    }
}

pub(super) fn program(mut pipe: impl Read, events: &SyncSender<Event>) -> io::Result<()> {
    let mut bytes = [0u8; 4096];
    let mut total = 0_usize;
    let pending = Pending::default();
    loop {
        let count = pipe.read(&mut bytes)?;
        if count == 0 {
            return Ok(());
        }
        if let Some(output) = pending.push(&bytes[..count])
            && events.send(Event::Pending(output)).is_err()
        {
            return Ok(());
        }
        if total <= LIMIT {
            total += count;
            if total > LIMIT {
                let _ = events.send(Event::Truncated);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_prompt_survives_a_busy_reader_and_split_scalars() {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let raw = "한🙂".repeat(LIMIT) + "\n질문> ";
        program(raw.as_bytes(), &tx).unwrap();
        let Event::Output(data) = rx.recv().unwrap().resolve() else {
            panic!()
        };
        assert!(data.len() <= LIMIT && data.capacity() <= LIMIT);
        assert!(std::str::from_utf8(&data).unwrap().ends_with("질문> "));
        assert!(matches!(rx.recv().unwrap(), Event::Truncated));
        assert!(rx.try_recv().is_err());
        let mut output = Vec::new();
        assert!(append(&mut output, raw.as_bytes()));
        assert!(std::str::from_utf8(&output).unwrap().ends_with("질문> "));
        for b in raw.bytes() {
            append(&mut output, &[b]);
        }
        assert!(std::str::from_utf8(&output).unwrap().ends_with("질문> "));
        let handoff = Pending::default();
        let token = handoff.push(b"enter").unwrap();
        assert!(handoff.push(b">").is_none());
        assert_eq!(token.take(), b"enter>");
        assert_eq!(handoff.push(b"next").unwrap().take(), b"next");
    }
}
