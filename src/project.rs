//! Lightweight navigation hints only. The compiler is the authority for
//! manifest validation, dependency resolution and actual build settings.
mod create;
mod dialog;
mod selection;
pub(crate) use selection::{Profile, Selection};

use crate::debugger::Target;
pub(crate) use dialog::{Dialog, Kind};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct Project {
    pub file: PathBuf,
    pub details: Option<Details>,
}

#[derive(Clone, Debug)]
pub(crate) struct Details {
    pub source: PathBuf,
    pub entry: Option<PathBuf>,
    pub target: Target,
    pub profile: Profile,
    pub output: PathBuf,
}

pub fn is_manifest(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "litsproj")
}

pub fn unique(root: &Path) -> Option<PathBuf> {
    let mut projects = root.read_dir().ok()?.filter_map(|item| {
        let item = item.ok()?;
        (item.file_type().ok()?.is_file() && is_manifest(&item.path())).then(|| item.path())
    });
    let first = projects.next()?;
    projects.next().is_none().then_some(first)
}

// Refuse links, Windows junctions and other reparse points when creating a
// file or following an automatic entry/log path. Never follow an arbitrary
// path read from a manifest out of the project.
pub fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

pub fn directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && plain(&m))
        && path.canonicalize().is_ok_and(|full| full == path)
}

pub fn beneath(root: &Path, relative: &Path) -> Option<PathBuf> {
    if relative.as_os_str().is_empty() {
        return None;
    }
    let mut path = root.to_owned();
    for part in relative.components() {
        match part {
            Component::Normal(item) => path.push(item),
            Component::CurDir => {}
            _ => return None,
        }
    }
    path.starts_with(root).then_some(path)
}

impl Project {
    pub fn open(file: PathBuf) -> Self {
        let details = Details::read(&file);
        Self { file, details }
    }

    pub fn discover(root: &Path, selected: Option<&Path>) -> Option<Self> {
        let file = selected
            .filter(|path| is_manifest(path) && path.parent() == Some(root))
            .map(Path::to_owned)
            .or_else(|| unique(root))?;
        Some(Self::open(file))
    }

    pub fn entry(&self) -> Option<&Path> {
        let path = self.details.as_ref()?.entry.as_deref()?;
        let meta = path.symlink_metadata().ok()?;
        (meta.is_file() && plain(&meta) && path.canonicalize().ok()? == path).then_some(path)
    }
}

fn quoted(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (value, tail) = if let Some(rest) = raw.strip_prefix('\'') {
        let (value, tail) = rest.split_once('\'')?;
        (value.to_owned(), tail)
    } else {
        let mut parser = serde_json::Deserializer::from_str(raw).into_iter::<String>();
        let value = parser.next()?.ok()?;
        (value, &raw[parser.byte_offset()..])
    };
    let tail = tail.trim_start();
    (tail.is_empty() || tail.starts_with('#')).then_some(value)
}

impl Details {
    fn read(file: &Path) -> Option<Self> {
        const MAX_MANIFEST: u64 = 256 * 1024;
        let meta = file.symlink_metadata().ok()?;
        if !meta.is_file() || !plain(&meta) || meta.len() > MAX_MANIFEST {
            return None;
        }
        let mut text = String::new();
        fs::File::open(file)
            .ok()?
            .take(MAX_MANIFEST + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_MANIFEST {
            return None;
        }
        Self::parse(file.parent()?, &text)
    }

    fn parse(root: &Path, text: &str) -> Option<Self> {
        let mut section = "";
        let (mut source, mut output, mut kind, mut entry, mut target, mut profile) =
            (None, None, None, None, None, None);
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if let Some(header) = line.strip_prefix('[') {
                section = header.split_once(']')?.0.trim();
                continue;
            }
            let Some((key, raw)) = line.split_once('=') else {
                continue;
            };
            let field = match (section, key.trim()) {
                ("project", "source_root") => &mut source,
                ("project", "kind") => &mut kind,
                ("project", "entry") => &mut entry,
                ("build", "target") => &mut target,
                ("build", "configuration") => &mut profile,
                ("build", "output_dir") => &mut output,
                _ => continue,
            };
            if field.replace(quoted(raw)?).is_some() {
                return None;
            }
        }
        let source = beneath(root, Path::new(source.as_deref().unwrap_or(".")))?;
        let target = Target::parse(target.as_deref().unwrap_or("vm"))?;
        let profile = Profile::parse(profile.as_deref()?)?;
        let output = beneath(root, Path::new(output.as_deref().unwrap_or("build")))?;
        let entry = match kind.as_deref()? {
            "library" => None,
            "executable" => {
                let name = entry?;
                if name.rsplit('.').next()? != "main"
                    || name
                        .split('.')
                        .any(|part| part.is_empty() || part.contains(['/', '\\', ':', '\0']))
                {
                    return None;
                }
                Some(beneath(&source, Path::new(&name.replace('.', "/")))?.with_extension("lits"))
            }
            _ => return None,
        };
        Some(Self {
            source,
            entry,
            target,
            profile,
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovers_the_selected_project_and_resolves_only_local_entries() {
        let root = crate::files::test_folder("manifest");
        let path = root.join("demo.litsproj");
        let entry = root.join("한글 # 1/game/main.lits");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "").unwrap();
        let text = "[project] # metadata\r\nkind = 'executable'\r\nsource_root = \"한글 # 1\" # text\r\nentry = 'game.main'\r\n[build]\r\ntarget = 'native'\r\nconfiguration = \"release\"\r\noutput_dir = 'out'\r\n";
        fs::write(&path, text).unwrap();
        let selected = Project::discover(&root, None).unwrap();
        assert_eq!(selected.entry(), Some(entry.as_path()));
        let parsed = selected.details.unwrap();
        assert_eq!(parsed.target, Target::Native);
        assert_eq!(
            parsed.output_for(parsed.defaults()),
            root.join("out/release")
        );
        fs::write(root.join("other.litsproj"), "").unwrap();
        assert!(Project::discover(&root, None).is_none());
        assert_eq!(Project::discover(&root, Some(&path)).unwrap().file, path);
        for bad in ["../outside", "/outside"] {
            assert!(Details::parse(&root, &text.replace("한글 # 1", bad)).is_none());
        }
        for bad in ["main.foo", ".main", "sub/dir.main", "bad..main"] {
            assert!(Details::parse(&root, &text.replace("game.main", bad)).is_none());
        }
    }
}
