//! Resolve a trusted Studio toolchain independently of the editor binary.
//! Neither the project tree nor PATH is searched for executable code.
mod single;

use serde_json::Value;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "litrity-studio-core.json";
const PROTOCOL: u64 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tools {
    pub engine: PathBuf,
    pub build: Option<PathBuf>,
    pub identity: String,
    pub analysis: bool,
    pub debugger: bool,
    pub single: bool,
    pub profiles: bool,
    pub terminal_input: bool,
    pub native_commands: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Missing,
    Incompatible,
    Invalid,
    Disconnected,
    Limit,
}

impl Fault {
    pub fn key(self) -> &'static str {
        match self {
            Self::Missing => "core_missing",
            Self::Incompatible => "core_incompatible",
            Self::Invalid => "core_invalid",
            Self::Disconnected => "analysis_unavailable",
            Self::Limit => "analysis_limit",
        }
    }
}

pub(crate) fn config(path: &Path) -> io::Result<Value> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > 256 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // serde_json's stream reader makes a read per byte. A remote or shared
    // filesystem turns that into hundreds of round trips even for a small file.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?
        .take(256 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 256 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let data: Value = serde_json::from_slice(&bytes)?;
    if !data.is_object() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

pub fn selection(prefs: &Value) -> Option<PathBuf> {
    prefs
        .get("compilerDirectory")
        .or_else(|| prefs.get("coreDirectory"))?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn executable(dir: &Path) -> PathBuf {
    dir.join(format!("litrity-debug{}", std::env::consts::EXE_SUFFIX))
}

fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

pub(crate) fn single_file(root: &Path) -> PathBuf {
    root.join(format!("litrityc{}", std::env::consts::EXE_SUFFIX))
}

fn legacy_file(root: &Path) -> PathBuf {
    root.join(format!("litrity{}", std::env::consts::EXE_SUFFIX))
}

impl Tools {
    fn standalone(engine: PathBuf) -> Result<Self, Fault> {
        match engine.symlink_metadata() {
            Ok(m) if m.is_file() && m.len() > 0 => Ok(Self {
                engine,
                build: None,
                identity: String::new(),
                analysis: true,
                debugger: true,
                single: true,
                profiles: false,
                terminal_input: false,
                native_commands: false,
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Fault::Missing),
            _ => Err(Fault::Invalid),
        }
    }

    // Only try the legacy names if the preferred file is absent. A development
    // tree can contain both its manifest and an unrelated CLI named litrity.
    pub fn selected(directory: &Path) -> Result<Self, Fault> {
        if !directory.is_absolute() {
            return Err(Fault::Invalid);
        }
        let root = directory.canonicalize().map_err(|_| Fault::Missing)?;
        match Self::standalone(single_file(&root)) {
            Err(Fault::Missing) => {}
            result => return result,
        }
        let info = match config(&root.join(MANIFEST)) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Self::standalone(legacy_file(&root));
            }
            Err(_) => return Err(Fault::Invalid),
        };
        if info["format"].as_u64() != Some(PROTOCOL) {
            return Err(Fault::Incompatible);
        }
        let id = info["build"]
            .as_str()
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
            .ok_or(Fault::Invalid)?;
        let dir = root.join("studio-core").join(id);
        let engine = executable(&dir);
        if !regular(&engine) || !dir.canonicalize().is_ok_and(|resolved| resolved == dir) {
            return Err(Fault::Invalid);
        }
        let analysis = info["analysis"].as_u64() == Some(PROTOCOL);
        let debugger = info["debugger"].as_u64() == Some(PROTOCOL);
        if !analysis && !debugger {
            return Err(Fault::Incompatible);
        }
        Ok(Self {
            engine,
            build: Some(root),
            identity: id.into(),
            analysis,
            debugger,
            single: false,
            profiles: false,
            terminal_input: false,
            native_commands: false,
        })
    }

    pub fn resolve(app: &Path, selected: Option<&Path>) -> Result<Self, Fault> {
        if let Some(dir) = selected {
            return Self::selected(dir);
        }
        // A broken or incomplete update must not silently change compilers.
        // Consult the old installation layout only when Compiler is absent.
        for name in ["Compiler", "Core"] {
            let drop_dir = app.join(name);
            match drop_dir.symlink_metadata() {
                Ok(m) if m.is_dir() => return Self::selected(&drop_dir),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(Fault::Invalid),
            }
        }
        // Studio builds record the specific build tree without copying any
        // project settings. Check it again for each new connection.
        let native = app.join("native-tools.json");
        if native.try_exists().map_err(|_| Fault::Invalid)? {
            let config = config(&native).map_err(|_| Fault::Invalid)?;
            let build = config["build"]
                .as_str()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(Fault::Invalid)?;
            if build
                .join(MANIFEST)
                .try_exists()
                .map_err(|_| Fault::Invalid)?
            {
                return Self::selected(&build);
            }
        }
        if app
            .join(MANIFEST)
            .try_exists()
            .map_err(|_| Fault::Invalid)?
        {
            return Self::selected(app);
        }
        // Original debugger-only installations still support the old protocol.
        let engine = executable(app);
        if !regular(&engine) {
            return Err(Fault::Missing);
        }
        Ok(Self {
            engine,
            build: None,
            identity: String::new(),
            analysis: false,
            debugger: true,
            single: false,
            profiles: false,
            terminal_input: false,
            native_commands: false,
        })
    }

    pub fn pin(self, app: &Path) -> Result<Self, Fault> {
        single::pin(app, self)
    }

    pub fn mode<'a>(
        &self,
        cmd: &'a mut std::process::Command,
        mode: &str,
    ) -> &'a mut std::process::Command {
        if self.single {
            cmd.arg("--studio");
        }
        cmd.arg(mode)
    }

    pub fn for_debug(app: &Path) -> io::Result<Self> {
        let selected = selection(&crate::settings::read(app));
        match Self::resolve(app, selected.as_deref()) {
            Ok(tools) if tools.debugger => Ok(tools),
            Err(Fault::Missing) => Err(io::ErrorKind::NotFound.into()),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Incompatible compiler debugger",
            )),
        }
    }

    pub fn label(&self) -> &str {
        self.identity
            .get(..10)
            .unwrap_or(if self.single { "litrity" } else { "–" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn compiler_folder_is_preferred_and_does_not_hide_a_failed_update() {
        let app = crate::files::test_folder("compiler-path");
        let old = app.join("Core");
        let current = app.join("Compiler");
        fs::create_dir(&old).unwrap();
        fs::write(legacy_file(&old), b"older").unwrap();
        assert_eq!(
            Tools::resolve(&app, None).unwrap().engine,
            legacy_file(&old)
        );
        fs::create_dir(&current).unwrap();
        assert_eq!(Tools::resolve(&app, None), Err(Fault::Missing));
        fs::write(single_file(&current), b"compiler").unwrap();
        let selected = Tools::resolve(&app, None).unwrap();
        assert!(selected.single);
        assert_eq!(selected.engine, single_file(&current));
        assert_eq!(
            Tools::resolve(&app, Some(&old)).unwrap().engine,
            legacy_file(&old)
        );
        assert_eq!(
            selected.engine.file_name().unwrap().to_str().unwrap(),
            format!("litrityc{}", std::env::consts::EXE_SUFFIX)
        );
        fs::write(current.join(MANIFEST), b"{}").unwrap();
        fs::write(legacy_file(&current), b"older").unwrap();
        assert_eq!(Tools::resolve(&app, None).unwrap(), selected);
        fs::write(single_file(&current), b"").unwrap();
        assert_eq!(Tools::resolve(&app, None), Err(Fault::Invalid));
        let old_only = json!({"coreDirectory":old});
        assert_eq!(selection(&old_only), Some(old.clone()));
        let both = json!({"coreDirectory":old,"compilerDirectory":current});
        assert_eq!(selection(&both), Some(current));
    }

    #[test]
    fn replacement_is_by_identity_without_mutating_the_running_tool() {
        let app = crate::files::test_folder("core-selection");
        let build = app.join("chosen");
        fs::create_dir(&build).unwrap();
        fs::write(
            app.join("native-tools.json"),
            json!({"build":build}).to_string(),
        )
        .unwrap();
        let publish = |id: &str, v: u64| {
            let directory = build.join("studio-core").join(id);
            fs::create_dir_all(&directory).unwrap();
            fs::write(executable(&directory), b"test").unwrap();
            fs::write(
                build.join(MANIFEST),
                json!({"build":id,"format":v,"debugger":1,"analysis":1}).to_string(),
            )
            .unwrap();
        };
        publish(&"a".repeat(64), 1);
        let old = Tools::resolve(&app, None).unwrap();
        publish(&"b".repeat(64), 1);
        let new = Tools::for_debug(&app).unwrap();
        assert_ne!(old.engine, new.engine);
        assert!(old.engine.is_file() && new.engine.is_file());
        publish(&"c".repeat(64), 2);
        assert_eq!(Tools::resolve(&app, None), Err(Fault::Incompatible));
        fs::write(
            build.join(MANIFEST),
            br#"{"format":1,"build":"../x","analysis":1}"#,
        )
        .unwrap();
        assert_eq!(Tools::resolve(&app, None), Err(Fault::Invalid));
        assert_eq!(
            Tools::resolve(&app, Some(Path::new("relative"))),
            Err(Fault::Invalid)
        );
    }
}
