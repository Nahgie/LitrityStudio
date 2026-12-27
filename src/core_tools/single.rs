//! A user-selected compiler remains replaceable while an older child runs.
//! The editor launches only verified copies in its own installation cache.
//! Hashes identify bytes. Trust comes from the operator choosing the folder.
use super::{Fault, Tools};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const MAX_IMAGE: u64 = 256 * 1024 * 1024;

#[derive(PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    change: (u64, u64, i64, i64),
}

fn stamp(path: &Path) -> io::Result<Stamp> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || !(1..=MAX_IMAGE).contains(&meta.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(Stamp {
        path: path.to_owned(),
        size: meta.len(),
        modified: meta.modified()?,
        created: meta.created().ok(),
        #[cfg(unix)]
        change: {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
        },
    })
}

fn transfer(source: &Stamp, mut out: impl Write) -> io::Result<String> {
    let mut file = File::open(&source.path)?.take(source.size + 1);
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut total = 0;
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 {
            break;
        }
        out.write_all(&buf[..count])?;
        hash.update(&buf[..count]);
        total += count as u64;
    }
    out.flush()?;
    if total != source.size || stamp(&source.path)? != *source {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").expect("writing to a string cannot fail");
    }
    Ok(hex)
}

fn directory(path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.is_dir() || path.canonicalize()? != path {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

struct Staging {
    directory: PathBuf,
    image: PathBuf,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if directory(&self.directory).is_ok() {
            let _ = fs::remove_file(&self.image);
            let _ = fs::remove_dir(&self.directory);
        }
    }
}

fn existing(cache: &Path, source: &Stamp, id: &str) -> io::Result<Option<Stamp>> {
    let target = cache.join(id);
    match target.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => {
            result?;
        }
    }
    directory(&target)?;
    let image = stamp(&super::single_file(&target))?;
    if image.size != source.size || transfer(&image, io::sink())? != id {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(image))
}

#[derive(Clone, Copy)]
struct Features {
    profiles: bool,
    terminal_input: bool,
    native_commands: bool,
}

fn publish(cache: &Path, source: &Stamp) -> io::Result<Option<(String, Stamp, Features)>> {
    match fs::create_dir(cache) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        result => result?,
    }
    directory(cache)?;
    // Restarting the editor with the same compiler should not write another
    // copy of the whole executable. Never trust the cache directory name alone.
    if fs::read_dir(cache)?.next().is_some() {
        let id = transfer(source, io::sink())?;
        if let Some(image) = existing(cache, source, &id)? {
            return Ok(features(&image.path)?.map(|support| (id, image, support)));
        }
    }
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| io::ErrorKind::Other)?;
    let temp = cache.join(format!("next-{:032x}", u128::from_le_bytes(nonce)));
    fs::create_dir(&temp)?;
    directory(&temp)?;
    let staging = Staging {
        image: super::single_file(&temp),
        directory: temp,
    };
    let file = File::create_new(&staging.image)?;
    let identity = transfer(source, &file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = source.path.symlink_metadata()?.permissions().mode();
        file.set_permissions(fs::Permissions::from_mode(mode & 0o755))?;
    }
    drop(file);
    // A partial copy, old CLI or incompatible host never becomes a
    // published image. Staging removes it on every unsuccessful path.
    let Some(support) = features(&staging.image)? else {
        return Ok(None);
    };
    let target = cache.join(&identity);
    let current = match existing(cache, source, &identity)? {
        Some(image) => image,
        None => match fs::rename(&staging.directory, &target) {
            Ok(()) => {
                directory(&target)?;
                stamp(&super::single_file(&target))?
            }
            Err(e) => existing(cache, source, &identity)?.ok_or(e)?,
        },
    };
    Ok(Some((identity, current, support)))
}

fn features(image: &Path) -> io::Result<Option<Features>> {
    let mut command = Command::new(image);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .current_dir(crate::debugger::project_cwd(
            image.parent().ok_or(io::ErrorKind::InvalidInput)?,
        ))
        .args(["--studio", "info"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Ok(None),
            Ok(None) if started.elapsed() < Duration::from_secs(15) => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    }
    let mut data = Vec::new();
    child
        .stdout
        .take()
        .ok_or(io::ErrorKind::InvalidData)?
        .take(4097)
        .read_to_end(&mut data)?;
    let info: Value = serde_json::from_slice(&data)?;
    Ok((data.len() <= 4096
        && info["studio"] == 1
        && info["analysis"] == 1
        && info["debugger"] == 1)
        .then_some(Features {
            profiles: info["projectProfiles"] == 1,
            terminal_input: info["terminalInput"] == 1,
            native_commands: info["nativeCommands"] == 1 && info["projectProfiles"] == 1,
        }))
}

struct Pinned {
    cache: PathBuf,
    source: Stamp,
    image: Stamp,
    id: String,
    support: Features,
}

// The debug runner and analysis watcher share the last immutable image.
// Neither hashing nor process startup is ever run by the GPUI foreground.
static LAST: Mutex<Option<Pinned>> = Mutex::new(None);

pub(super) fn pin(app: &Path, mut tools: Tools) -> Result<Tools, Fault> {
    if !tools.single {
        return Ok(tools);
    }
    let cache = app
        .canonicalize()
        .map_err(|_| Fault::Invalid)?
        .join(".compiler-images");
    let mut last = LAST.lock().map_err(|_| Fault::Invalid)?;
    let source = stamp(&tools.engine).map_err(|_| Fault::Invalid)?;
    if let Some(pinned) = last.as_ref()
        && pinned.cache == cache
        && pinned.source == source
        && directory(&cache).is_ok()
        && directory(&cache.join(&pinned.id)).is_ok()
        && stamp(&pinned.image.path).is_ok_and(|current| current == pinned.image)
    {
        tools.engine = pinned.image.path.clone();
        tools.identity = pinned.id.clone();
        tools.profiles = pinned.support.profiles;
        tools.terminal_input = pinned.support.terminal_input;
        tools.native_commands = pinned.support.native_commands;
        return Ok(tools);
    }
    let (id, image, support) = publish(&cache, &source)
        .map_err(|_| Fault::Invalid)?
        .ok_or(Fault::Incompatible)?;
    if stamp(&source.path).map_err(|_| Fault::Invalid)? != source
        || stamp(&image.path).map_err(|_| Fault::Invalid)? != image
    {
        return Err(Fault::Invalid);
    }
    tools.engine = image.path.clone();
    tools.identity = id.clone();
    tools.profiles = support.profiles;
    tools.terminal_input = support.terminal_input;
    tools.native_commands = support.native_commands;
    *last = Some(Pinned {
        cache,
        source,
        image,
        id,
        support,
    });
    Ok(tools)
}
