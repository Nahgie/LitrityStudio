use super::{Target, directory};
use crate::files::FileError;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn component(text: &str) -> bool {
    if text.is_empty()
        || text.ends_with(['.', ' '])
        || text.eq_ignore_ascii_case(".git")
        || text.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || text.chars().any(char::is_control)
    {
        return false;
    }
    // Keep the same set of portable file names on all three desktop platforms.
    let stem = text
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn project_name(input: &str) -> Result<&str, FileError> {
    let name = input.strip_suffix(".litsproj").unwrap_or(input);
    if !name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || !component(name)
    {
        return Err(FileError::Message("project_name_invalid"));
    }
    Ok(name)
}

fn exclusive(err: io::Error) -> FileError {
    if err.kind() == io::ErrorKind::AlreadyExists {
        FileError::Message("creation_exists")
    } else {
        err.into()
    }
}

fn write_new(path: &Path, contents: &str) -> Result<(), FileError> {
    let mut file = fs::File::create_new(path).map_err(exclusive)?;
    if let Err(err) = file
        .write_all(contents.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err.into());
    }
    Ok(())
}

pub(super) fn file(root: &Path, base: &Path, input: &str) -> Result<PathBuf, FileError> {
    let mut parts = input.split(['/', '\\']);
    if !parts.clone().all(component) || input.len() > 4096 {
        return Err(FileError::Message("file_name_invalid"));
    }
    let name = parts
        .next_back()
        .ok_or(FileError::Message("file_name_invalid"))?;
    if !base.starts_with(root) || !directory(base) {
        return Err(FileError::Message("outside"));
    }
    let mut path = base.to_owned();
    let mut created = Vec::new();
    let result = (|| {
        for part in parts {
            path.push(part);
            match fs::create_dir(&path) {
                Ok(()) => created.push(path.clone()),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err.into()),
            }
            if !directory(&path) {
                return Err(FileError::Message("outside"));
            }
        }
        path.push(name);
        write_new(&path, "")?;
        Ok(path)
    })();
    if result.is_err() {
        for dir in created.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
    result
}

pub(super) fn project(
    base: &Path,
    input: &str,
    target: Target,
    release: bool,
    indent: &str,
) -> Result<PathBuf, FileError> {
    let name = project_name(input)?;
    if !directory(base) {
        return Err(FileError::Message("no_folder"));
    }
    let root = base.join(name);
    let src = root.join("src");
    let entry = src.join("main.lits");
    let manifest = root.join(format!("{name}.litsproj"));
    let mode = if target == Target::Native {
        "native"
    } else {
        "vm"
    };
    let profile = if release { "release" } else { "debug" };
    let settings = format!(
        "[project]\nname = \"{name}\"\nkind = \"executable\"\nentry = \"main\"\nsource_root = \"src\"\n\n[build]\ntarget = \"{mode}\"\nconfiguration = \"{profile}\"\noutput_dir = \"build\"\n"
    );
    let main = format!(
        "entry fn main() -> i32\n{indent}io.println(\"Hello, Litrity!\");\n{indent}return 0;\nmain end\n"
    );
    // Reserve a fresh directory and publish its manifest last. A failed
    // creation never removes an existing directory or truncates a file.
    fs::create_dir(&root).map_err(exclusive)?;
    if let Err(err) = fs::create_dir(&src) {
        let _ = fs::remove_dir(&root);
        return Err(exclusive(err));
    }
    let result = write_new(&entry, &main).and_then(|_| {
        let result = write_new(&manifest, &settings);
        if result.is_err() {
            let _ = fs::remove_file(&entry);
        }
        result
    });
    if let Err(error) = result {
        let _ = fs::remove_dir(&src);
        let _ = fs::remove_dir(&root);
        return Err(error);
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;

    #[test]
    fn new_files_are_exclusive_and_stay_in_the_workspace() {
        let base = crate::files::test_folder("create-files");
        let root = base.join("작업 공간");
        fs::create_dir(&root).unwrap();
        for invalid in [
            "",
            "test/",
            "/main",
            "NUL.txt",
            "C:foo",
            ".git/config",
            "../escape",
            "sub/../../oops",
            "foo\\..\\x",
            "a//b",
            "a.",
            "a\nb",
        ] {
            assert!(file(&root, &root, invalid).is_err(), "{invalid}");
        }
        assert!(file(&root, &base, "outside").is_err());
        let f = file(&root, &root, "src/한글 이름.lits").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"");
        fs::write(&f, "원래 내용").unwrap();
        assert!(file(&root, &root, "src\\한글 이름.lits").is_err());
        assert_eq!(fs::read_to_string(&f).unwrap(), "원래 내용");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&base, root.join("jump")).unwrap();
            assert!(file(&root, &root, "jump/outside.lits").is_err());
            assert!(!base.join("outside.lits").exists());
        }
    }

    #[test]
    fn project_creation_matches_the_compiler_template() {
        let root = crate::files::test_folder("create-project");
        for invalid in [
            "",
            "한글",
            "_test",
            "bad name",
            "NUL",
            "a.b",
            "../secret",
            "X\"\n",
        ] {
            assert!(
                project(&root, invalid, Target::Vm, false, "\t").is_err(),
                "{invalid}"
            );
        }
        for (mode, release, name) in [
            (Target::Vm, false, "App-1"),
            (Target::Native, true, "My_App"),
        ] {
            let path = project(&root, &format!("{name}.litsproj"), mode, release, "\t").unwrap();
            assert_eq!(path, root.join(name).join(format!("{name}.litsproj")));
            let project_data = Project::open(path.clone());
            let entry = project_data.entry().unwrap();
            assert_eq!(project_data.details.as_ref().unwrap().target, mode);
            assert_eq!(
                project_data.details.as_ref().unwrap().profile.name(),
                if release { "release" } else { "debug" }
            );
            assert!(fs::read_to_string(entry).unwrap().contains("\n\treturn 0;"));
            fs::write(entry, "edited").unwrap();
            assert!(project(&root, name, mode, release, "\t").is_err());
            assert_eq!(fs::read_to_string(entry).unwrap(), "edited");
        }
    }
}
