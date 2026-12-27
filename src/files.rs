use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 8 * 1024 * 1024;

pub fn file_has_bom(path: &Path) -> bool {
    let mut prefix = [0; 3];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut prefix))
        .is_ok()
        && prefix == [0xef, 0xbb, 0xbf]
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn language(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()) {
        Some("lits") => "Litrity",
        Some("litsproj" | "toml") => "TOML",
        Some("md") => "Markdown",
        Some("rs") => "Rust",
        Some("json") => "JSON",
        _ => "Plain Text",
    }
}

#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub depth: usize,
    pub folder: bool,
}

pub fn entries(dir: &Path, depth: usize) -> io::Result<Vec<Entry>> {
    let mut rows = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_symlink() || !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        if kind.is_dir()
            && matches!(
                item.file_name().to_str(),
                Some(".git" | "target" | "node_modules")
            )
        {
            continue;
        }
        rows.push(Entry {
            path: item.path(),
            depth,
            folder: kind.is_dir(),
        });
    }
    rows.sort_by_cached_key(|e| (!e.folder, name(&e.path).to_lowercase()));
    Ok(rows)
}

#[derive(Debug)]
pub enum FileError {
    Message(&'static str),
    System(io::Error),
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        Self::System(error)
    }
}

fn read_text(path: &Path) -> Result<String, FileError> {
    if !path.is_file() {
        return Err(FileError::Message("regular_only"));
    }
    let mut raw = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_BYTES {
        return Err(FileError::Message("large"));
    }
    if raw.contains(&0) {
        return Err(FileError::Message("binary"));
    }
    String::from_utf8(raw).map_err(|_| FileError::Message("utf8"))
}

pub struct Document {
    pub path: PathBuf,
    original: String,
    pub ending: &'static str,
}

impl Document {
    pub fn load(root: &Path, path: &Path) -> Result<Self, FileError> {
        let path = path.canonicalize()?;
        if !path.starts_with(root) {
            return Err(FileError::Message("outside"));
        }
        let original = read_text(&path)?;
        Self::from_text(path, original)
    }

    fn from_text(path: PathBuf, original: String) -> Result<Self, FileError> {
        let cr = original.bytes().filter(|b| *b == b'\r').count();
        let lf = original.bytes().filter(|b| *b == b'\n').count();
        let ending = if cr == 0 {
            "LF"
        } else if cr == lf && cr == original.matches("\r\n").count() {
            "CRLF"
        } else {
            return Err(FileError::Message("mixed"));
        };
        Ok(Self {
            path,
            original,
            ending,
        })
    }

    pub fn is_source(&self) -> bool {
        matches!(
            self.path.extension().and_then(|s| s.to_str()),
            Some("lits" | "litsproj")
        )
    }

    pub fn has_bom(&self) -> bool {
        self.original.starts_with('\u{feff}')
    }

    pub fn needs_bom_removal(&self) -> bool {
        self.has_bom() && self.is_source()
    }

    pub fn text(&self) -> String {
        let text = if self.is_source() {
            self.original.trim_start_matches('\u{feff}')
        } else {
            self.original
                .strip_prefix('\u{feff}')
                .unwrap_or(&self.original)
        };
        text.replace("\r\n", "\n")
    }

    pub fn unchanged(&self) -> Result<bool, FileError> {
        Ok(read_text(&self.path)? == self.original)
    }

    fn encode(&self, text: &str) -> String {
        let mut result = String::new();
        // The Core lexer and the project reader both reject a leading U+FEFF.
        // A file is only rewritten on an explicit save.
        let text = if self.is_source() {
            text.trim_start_matches('\u{feff}')
        } else {
            if self.has_bom() {
                result.push('\u{feff}');
            }
            text
        };
        let normalized = text.replace("\r\n", "\n");
        if self.ending == "CRLF" {
            result.push_str(&normalized.replace('\n', "\r\n"));
        } else {
            result.push_str(&normalized);
        }
        result
    }

    pub fn save(&mut self, text: &str) -> Result<(), FileError> {
        let bytes = self.encode(text);
        if bytes.len() as u64 > MAX_BYTES
            || bytes.contains('\0')
            || bytes.replace("\r\n", "").contains('\r')
        {
            return Err(FileError::Message("invalid"));
        }
        let permissions = fs::metadata(&self.path)?.permissions();
        if permissions.readonly() {
            return Err(FileError::Message("readonly"));
        }
        let temp = self
            .path
            .with_file_name(format!(".litrity-save-{}.tmp", std::process::id()));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        let result = (|| {
            let mut file = file;
            file.set_permissions(permissions)?;
            file.write_all(bytes.as_bytes())?;
            file.sync_all()?;
            drop(file);
            if self.path.canonicalize()? != self.path || read_text(&self.path)? != self.original {
                return Err(FileError::Message("conflict"));
            }
            fs::rename(&temp, &self.path).map_err(FileError::System)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        self.original = bytes;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn test_folder(prefix: &str) -> PathBuf {
    let mut root = crate::test_crate().canonicalize().unwrap();
    // Detect the integrated checkout for plain cargo test as well as the
    // build scripts. Standalone tests only need the crate itself.
    let parts: &[&str] = if root
        .parent()
        .is_some_and(|p| p.join("LitrityTest/AGENTS.md").is_file())
    {
        root.pop();
        &["LitrityTest", "out", "studio", "evidence"]
    } else {
        &["target", "tests"]
    };
    for part in parts {
        root.push(part);
        if !root.exists() {
            fs::create_dir_all(&root).unwrap();
        }
        assert_eq!(root.canonicalize().unwrap(), root);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = root.join(format!("{prefix}-{}-{stamp}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    folder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_utf8_bom_crlf_and_combining_characters() {
        for value in ["한글💡\n한", "\u{feff}안녕\r\n🙂\r\n", "한글"] {
            let doc = Document::from_text(PathBuf::new(), value.into()).unwrap();
            assert_eq!(doc.encode(&doc.text()), value);
        }
        assert!(Document::from_text(PathBuf::new(), "x\r\ny\n".into()).is_err());
    }

    #[test]
    fn only_litrity_inputs_drop_the_utf8_signature_on_save() {
        let folder = test_folder("signature");
        let plain = "// 한글 \u{feff} 📖\r\n";
        let signed = format!("\u{feff}{plain}");
        for file in ["main.lits", "서재.litsproj", "목록.txt"] {
            let path = folder.join(file);
            fs::write(&path, &signed).unwrap();
            let mut doc = Document::load(&folder, &path).unwrap();
            assert!(file_has_bom(&path) && doc.has_bom() && doc.unchanged().unwrap());
            assert_eq!(doc.text(), plain.replace("\r\n", "\n"));
            let source = file != "목록.txt";
            assert_eq!(doc.needs_bom_removal(), source);
            doc.save(&doc.text()).unwrap();
            assert_eq!(doc.has_bom(), !source);
            assert_eq!(file_has_bom(&path), !source);
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                if source { plain } else { &signed }
            );
            if source {
                doc.save(&signed).unwrap();
                assert_eq!(fs::read_to_string(&path).unwrap(), plain);
            }
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn protects_external_edits_and_rejects_invalid_bytes() {
        let folder = test_folder("files");
        let root = folder.parent().unwrap();
        let path = folder.join("테스트.lits");
        fs::write(&path, "파일\r\n").unwrap();
        let mut doc = Document::load(root, &path).unwrap();
        doc.save("안녕하세요 🍃\n").unwrap();
        assert_eq!(read_text(&path).unwrap(), "안녕하세요 🍃\r\n");
        fs::write(&path, "새 내용").unwrap();
        assert!(doc.save("다른 내용").is_err());
        assert_eq!(read_text(&path).unwrap(), "새 내용");
        // CP949, UTF-16LE, malformed UTF-8 and a truncated Unicode scalar.
        for bytes in [
            &[0xc7, 0xd1, 0xb1, 0xdb][..],
            &[0xff, 0xfe, 0x5c, 0xd5],
            &[0xc0, 0xaf],
            &[0xf0, 0x9f, 0x8c],
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(matches!(
                Document::load(root, &path),
                Err(FileError::Message("utf8"))
            ));
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, b"").unwrap();
        let mut doc = Document::load(root, &path).unwrap();
        doc.save("라이트리티 Studio 🌱").unwrap();
        assert_eq!(fs::read(&path).unwrap(), "라이트리티 Studio 🌱".as_bytes());
        fs::write(&path, [0]).unwrap();
        assert!(Document::load(root, &path).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
