//! Read only the stage files created for the current invocation. Older
//! compilers can omit them. Console reporting must never gate execution.
use super::{Build, Event};
use crate::project::{directory, plain};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

pub(crate) const LIMIT: usize = 64 * 1024;
const INTERVAL: Duration = Duration::from_millis(120);
const MAX_HISTORY: usize = 4096;

type Events = SyncSender<Event>;

struct Folder {
    path: PathBuf,
    old: HashSet<OsString>,
    found: Option<PathBuf>,
}

impl Folder {
    fn watch(path: PathBuf) -> Option<Self> {
        let mut old = HashSet::new();
        if path.try_exists().ok()? {
            if !directory(&path) {
                return None;
            }
            for entry in fs::read_dir(&path).ok()? {
                if old.len() >= MAX_HISTORY {
                    return None;
                }
                old.insert(entry.ok()?.file_name());
            }
        }
        Some(Self {
            path,
            old,
            found: None,
        })
    }

    fn locate(&mut self) -> Option<&Path> {
        if self.found.is_none() {
            if !directory(&self.path) {
                return None;
            }
            let mut found = None;
            for entry in fs::read_dir(&self.path).ok()?.take(MAX_HISTORY + 2) {
                let entry = entry.ok()?;
                let name = entry.file_name();
                if self.old.contains(&name) || !entry.file_type().ok()?.is_dir() {
                    continue;
                }
                let name = name.to_str()?;
                if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    continue;
                }
                let path = entry.path();
                // Ambiguous concurrent invocations: do not guess.
                if found.is_some() || !directory(&path) {
                    return None;
                }
                found = Some(path);
            }
            self.found = found;
        }
        self.found.as_deref()
    }
}

pub(super) struct Feed {
    stages: Option<Folder>,
    invocation: Option<Folder>,
    offsets: [u64; 4],
    reported: [bool; 2],
    next: Instant,
    remaining: usize,
}

impl Feed {
    pub fn new(output: &Path) -> Self {
        let work = output.join(".litrity");
        Self {
            stages: Folder::watch(work.join("bootstrap-logs")),
            invocation: Folder::watch(work.join("invocations")),
            offsets: [0; 4],
            reported: [false; 2],
            next: Instant::now(),
            remaining: LIMIT,
        }
    }

    pub fn poll(&mut self, events: &Events, finished: Option<bool>) {
        if self.remaining == 0 || (finished.is_none() && Instant::now() < self.next) {
            return;
        }
        self.next = Instant::now() + INTERVAL;
        if let Some(dir) = self.stages.as_mut().and_then(Folder::locate) {
            // A compiler can create empty files before the first line arrives.
            for (i, name) in [
                "bundle-configure.out",
                "bundle-configure.err",
                "bundle-build.out",
                "bundle-build.err",
            ]
            .iter()
            .enumerate()
            {
                let path = dir.join(name);
                let phase = i / 2;
                if !self.reported[phase] && path.is_file() {
                    self.reported[phase] = true;
                    let key = if phase == 0 {
                        "build_configure"
                    } else {
                        "build_compile"
                    };
                    let _ = events.send(Event::Build(Build::Step(key)));
                }
                tail(
                    &path,
                    &mut self.offsets[i],
                    &mut self.remaining,
                    finished.is_some(),
                    events,
                );
            }
        }
        if finished == Some(false)
            && let Some(dir) = self.invocation.as_mut().and_then(Folder::locate)
        {
            tail(
                &dir.join("Build.log"),
                &mut 0,
                &mut self.remaining,
                true,
                events,
            );
        }
    }
}

// Each tail contains complete lines, including when a Korean syllable was
// split across writes. The maximum is shared across files for this build.
pub(super) fn tail(
    path: &Path,
    offset: &mut u64,
    remaining: &mut usize,
    finished: bool,
    events: &Events,
) {
    if *remaining == 0 {
        return;
    }
    let Ok(meta) = path.symlink_metadata() else {
        return;
    };
    if !meta.is_file()
        || !plain(&meta)
        || meta.len() <= *offset
        || !path.canonicalize().is_ok_and(|p| p == path)
    {
        return;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return;
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return;
    }
    let mut bytes = Vec::new();
    if file
        .take(*remaining as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return;
    }
    let truncated = bytes.len() > *remaining;
    if truncated {
        bytes.truncate(*remaining);
    } else if !finished {
        let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else {
            return;
        };
        bytes.truncate(end + 1);
    }
    *offset += bytes.len() as u64;
    *remaining -= bytes.len();
    if !bytes.is_empty() {
        let mut data = String::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            decode_line(line, &mut data);
        }
        let _ = events.send(Event::Build(Build::Lines(data)));
    }
    if truncated || *remaining == 0 {
        let _ = events.send(Event::Build(Build::Truncated));
    }
}

fn decode_line(line: &[u8], result: &mut String) {
    if let Ok(text) = std::str::from_utf8(line) {
        result.push_str(text);
        return;
    }
    // MSVC can mix ACP diagnostics with Ninja's UTF-8 messages. This
    // display-only fallback never touches an editor document.
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
        let mut wide = vec![0u16; line.len()];
        // SAFETY: Both buffers are live and disjoint. Each length is
        // bounded by LIMIT bytes/units and excludes any terminator.
        let n = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                0,
                line.as_ptr(),
                line.len() as i32,
                wide.as_mut_ptr(),
                wide.len() as i32,
            )
        };
        if n > 0 {
            result.push_str(&String::from_utf16_lossy(&wide[..n as usize]));
            return;
        }
    }
    result.push_str(&String::from_utf8_lossy(line));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_invocation_only_tails_complete_lines_and_caps_bytes() {
        let output = crate::files::test_folder("native-log");
        let logs = output.join(".litrity/bootstrap-logs");
        fs::create_dir_all(logs.join("old-1")).unwrap();
        fs::write(logs.join("old-1/bundle-build.out"), "old data\n").unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(12);
        let mut feed = Feed::new(&output);
        feed.poll(&tx, None);
        assert!(rx.try_recv().is_err());
        let current = logs.join("new-2");
        fs::create_dir(&current).unwrap();
        let path = current.join("bundle-build.out");
        let example = "한국어\n경고".as_bytes();
        fs::write(&path, &example[..11]).unwrap();
        feed.next = Instant::now();
        feed.poll(&tx, None);
        assert!(matches!(
            rx.recv().unwrap(),
            Event::Build(Build::Step("build_compile"))
        ));
        assert!(matches!(rx.recv().unwrap(),Event::Build(Build::Lines(s)) if s=="한국어\n"));
        fs::write(&path, example).unwrap();
        feed.poll(&tx, Some(true));
        assert!(matches!(rx.recv().unwrap(),Event::Build(Build::Lines(s)) if s=="경고"));
        assert!(rx.try_recv().is_err());
        fs::write(&path, vec![b'A'; LIMIT * 3]).unwrap();
        feed.poll(&tx, Some(true));
        assert!(
            matches!(rx.recv().unwrap(),Event::Build(Build::Lines(s)) if s.len()==LIMIT-example.len())
        );
        assert!(matches!(rx.recv().unwrap(), Event::Build(Build::Truncated)));
        assert!(rx.try_recv().is_err());
    }
}
