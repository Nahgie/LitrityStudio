//! Project-local import hints. Called on the prediction worker only. Core
//! remains responsible for dependency graphs and complete source validation.
use crate::{
    project,
    syntax::{self, Kind},
};
use gpui_kit::component::input::Rope;
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::Read,
    path::Path,
};

const DOCUMENT: usize = crate::highlight::LIMIT;
const TOKENS: usize = 12_288;
const PREVIEW: usize = 64 * 1024;
const HEADER: usize = 2048;
const DEPTH: usize = 5;
const DIRECTORIES: usize = 24;
const ENTRIES: usize = 384;
const FILES: usize = 80;

fn component(name: &str) -> bool {
    name.len() <= 256
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && syntax::is_block_name(name)
}

fn words(source: &str) -> impl Iterator<Item = &str> {
    syntax::tokens(source)
        .filter(|(_, kind)| *kind != Kind::Comment)
        .map(|(span, _)| &source[span])
}

// Includes introduce only the final access name. Two different paths ending
// in the same identifier would make the second include invalid (§21.4).
fn imported(tokens: &[&str], mut found: impl FnMut(&str, bool)) {
    for (i, &token) in tokens.iter().enumerate() {
        if token != "include" || i > 0 && tokens[i - 1] == "native" {
            continue;
        }
        let mut rest = &tokens[i + 1..];
        let mut direct = true;
        while let [name, separator, tail @ ..] = rest {
            if !component(name) {
                break;
            }
            match *separator {
                ";" => {
                    found(name, direct);
                    break;
                }
                "." => {
                    direct = false;
                    rest = tail;
                }
                _ => break,
            }
        }
    }
}

fn top_level(tokens: &[&str]) -> bool {
    let mut owner = None;
    for pair in tokens.windows(2) {
        if owner == Some(pair[0]) && pair[1] == "end" {
            owner = None;
        } else if owner.is_none()
            && matches!(pair[0], "fn" | "class" | "enum" | "interface")
            && component(pair[1])
        {
            owner = Some(pair[1]);
        }
    }
    owner.is_none() && matches!(tokens.last().copied(), None | Some(";" | "end"))
}

fn read(path: &Path, preview: bool) -> Option<String> {
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file()
        || !project::plain(&metadata)
        || (preview && metadata.len() > PREVIEW as u64)
        || path.canonicalize().ok()? != path
    {
        return None;
    }
    let limit = if preview { PREVIEW } else { HEADER };
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > limit {
        if preview {
            return None;
        }
        // The header budget may end inside a UTF-8 code point.
        if let Err(error) = std::str::from_utf8(&bytes)
            && error.error_len().is_none()
        {
            bytes.truncate(error.valid_up_to());
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn matches_module(source: &str, name: &str) -> bool {
    let mut tokens = words(source.trim_start_matches('\u{feff}')).peekable();
    if tokens.peek() == Some(&"module") {
        tokens.next();
        for (i, part) in name.split('.').enumerate() {
            if (i > 0 && tokens.next() != Some(".")) || tokens.next() != Some(part) {
                return false;
            }
        }
        if tokens.next() != Some(";") {
            return false;
        }
    }
    !tokens.any(|word| word == "entry")
}

// Reject ordinary requests before allocating or reading files. The full lexer
// below decides whether the match is a keyword in a top-level declaration.
pub(super) fn near_include(text: &Rope, start: usize) -> bool {
    const KEYWORD: &[u8] = b"include";
    let mut matched = 0;
    for (i, ch) in text.chars_at(start).reversed().take(512).enumerate() {
        if ch == ';' || i == 0 && !ch.is_ascii_whitespace() && !matches!(ch, '.' | '/') {
            return false;
        }
        if ch == KEYWORD[KEYWORD.len() - 1 - matched] as char {
            matched += 1;
            if matched == KEYWORD.len() {
                return true;
            }
        } else {
            matched = usize::from(ch == 'e');
        }
    }
    false
}

/// Names replace the current identifier only, preserving any typed directory
/// prefix. None means this request belongs to the normal completion provider.
pub(super) fn imports(
    text: &Rope,
    start: usize,
    path: &Path,
    source: &Path,
) -> Option<Vec<String>> {
    if start > text.len()
        || !text.is_char_boundary(start)
        || text.len() > DOCUMENT
        || !near_include(text, start)
    {
        return None;
    }
    let document = text.to_string();
    let mut tokens = Vec::new();
    let mut split = 0;
    for (span, kind) in syntax::tokens(&document) {
        if kind == Kind::Comment {
            if span.start < start && span.end >= start && !document[span].ends_with("*/") {
                return None;
            }
            continue;
        }
        if tokens.len() == TOKENS {
            return None;
        }
        split += usize::from(span.start < start);
        tokens.push(&document[span]);
    }
    let before = &tokens[..split];
    let at = before.iter().rposition(|&token| token == "include")?;
    let prefix = &before[at + 1..];
    if !top_level(&before[..at])
        || prefix.len() % 2 != 0
        || !prefix
            .chunks_exact(2)
            .all(|p| component(p[0]) && p[1] == ".")
    {
        return None;
    }
    let mut used = HashSet::new();
    imported(&tokens, |name, _| {
        used.insert(name.to_owned());
    });
    Some(discover(path, source, prefix, &used))
}

fn discover(path: &Path, source: &Path, prefix: &[&str], used: &HashSet<String>) -> Vec<String> {
    let mut result = Vec::new();
    if !path.starts_with(source) || !project::directory(source) || prefix.len() / 2 > DEPTH {
        return result;
    }
    let mut base = source.to_owned();
    for name in prefix.iter().step_by(2) {
        base.push(name);
        if !project::directory(&base) {
            return result;
        }
    }
    let qualified = prefix.concat();
    let mut queue = VecDeque::from([(base, String::new(), prefix.len() / 2)]);
    let (mut dirs, mut entries, mut files) = (1, 0, 0);
    'walk: while let Some((dir, parent, depth)) = queue.pop_front() {
        let Ok(list) = fs::read_dir(dir) else {
            continue;
        };
        for item in list {
            if entries >= ENTRIES || files >= FILES {
                break 'walk;
            }
            entries += 1;
            let Ok(item) = item else { continue };
            let file = item.path();
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() && depth < DEPTH && dirs < DIRECTORIES {
                let Some(name) = file.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if component(name)
                    && !matches!(name, "target" | "node_modules")
                    && project::directory(&file)
                {
                    dirs += 1;
                    let prefix = format!("{parent}{name}.");
                    queue.push_back((file, prefix, depth + 1));
                }
            } else if kind.is_file()
                && file != path
                && file.extension().is_some_and(|s| s == "lits")
            {
                let Some(name) = file.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !component(name)
                    || used.contains(name)
                    || qualified.len() + parent.len() + name.len() > 256
                {
                    continue;
                }
                files += 1;
                let label = format!("{parent}{name}");
                if read(&file, false)
                    .is_some_and(|s| matches_module(&s, &format!("{qualified}{label}")))
                {
                    result.push(label);
                }
            }
        }
    }
    result.sort_unstable();
    result
}

/// Prefer the matching editor snapshot. Only a direct, explicitly included
/// module may cause a file read. Never follow a second import from that file.
pub(super) fn sibling(
    text: &Rope,
    start: usize,
    path: &Path,
    source: &Path,
    open: Option<Rope>,
) -> Option<Rope> {
    if start > DOCUMENT
        || start > text.len()
        || !text.is_char_boundary(start)
        || !path.starts_with(source)
    {
        return None;
    }
    let prefix = text.slice(..start).to_string();
    if !prefix.contains("include") {
        return None;
    }
    let tokens: Vec<_> = words(&prefix).take(TOKENS + 1).collect();
    if tokens.len() > TOKENS {
        return None;
    }
    let [before @ .., receiver, "."] = &tokens[..] else {
        return None;
    };
    if !component(receiver) || before.last() == Some(&".") {
        return None;
    }
    let mut direct = false;
    imported(before, |name, simple| direct |= simple && name == *receiver);
    let file = source.join(format!("{receiver}.lits"));
    if !direct || file == path {
        return None;
    }
    if let Some(open) = open {
        return (open.len() <= PREVIEW).then_some(open);
    }
    if !project::directory(source) {
        return None;
    }
    let contents = read(&file, true)?;
    let body = contents.trim_start_matches('\u{feff}');
    matches_module(body, receiver).then(|| Rope::from(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_source_root_paths_and_replaces_only_the_last_segment() {
        let root = crate::files::test_folder("module-names");
        let source = root.join("코드");
        let path = source.join("game/scene.lits");
        fs::create_dir_all(source.join("game")).unwrap();
        fs::write(root.join("outside.lits"), "").unwrap();
        for (file, body) in [
            ("game/scene.lits", ""),
            ("game/player.lits", "module game.player;"),
            ("game/player.health.lits", "module game.player;"),
            ("game/score.lits", ""),
            ("main.lits", "entry fn main() -> i32\nmain end"),
            ("catalog.lits", "\u{feff}// 한국어\nmodule catalog;"),
            ("other.lits", "module catalog;"),
            ("if.lits", ""),
            ("i32.lits", ""),
            ("bad-name.lits", ""),
            ("4ever.lits", ""),
            ("_.lits", ""),
            ("notes.txt", ""),
        ] {
            fs::write(source.join(file), body).unwrap();
        }
        let names = |before: &str, after: &str| {
            let body = format!("{before}{after}");
            imports(&Rope::from(body.as_str()), before.len(), &path, &source).unwrap()
        };
        assert_eq!(
            names("include ", ""),
            ["catalog", "game.player", "game.score"]
        );
        assert_eq!(names("include game.", "pl;"), ["player", "score"]);
        assert_eq!(
            names("include catalog;\ninclude ", "\ninclude other.player;"),
            ["game.score"]
        );
        assert_eq!(
            names(
                "// include catalog;\ninclude /*a*/ game . ",
                "\n// include game.player;"
            ),
            ["player", "score"]
        );
        assert!(names("include missing.", "").is_empty());
    }

    #[test]
    fn ignores_native_headers_and_non_import_contexts() {
        let root = crate::files::test_folder("not-imports");
        for doc in [
            "native include ",
            "// include ",
            "/* include ",
            "local title:string = \"include ",
            "entry fn main() -> i32\n    local x:i32 = 1;\n    include ",
            "include ../",
            "include if.",
            "include catalog;\ncatalog.",
        ] {
            assert!(
                imports(&Rope::from(doc), doc.len(), &root.join("main.lits"), &root).is_none(),
                "{doc}"
            );
        }
    }

    #[test]
    fn direct_receiver_prefers_editor_then_bounded_utf8_disk_contents() {
        let root = crate::files::test_folder("module-receiver");
        let module = root.join("catalog.lits");
        let load = |doc: &str, open: Option<Rope>| {
            sibling(
                &Rope::from(doc),
                doc.len(),
                &root.join("main.lits"),
                &root,
                open,
            )
            .map(|r| r.to_string())
        };
        let request = "include catalog;\nentry fn main() -> i32\ncatalog.";
        let exported = "module catalog;\nglobal count:i32 = 1;";
        fs::write(&module, format!("\u{feff}{exported}")).unwrap();
        assert_eq!(load(request, None).as_deref(), Some(exported));
        assert_eq!(
            load(request, Some(Rope::from("global count:i32 = 2;"))).unwrap(),
            "global count:i32 = 2;"
        );
        for doc in [
            "catalog.",
            "// include catalog;\ncatalog.",
            "include library.catalog;\ncatalog.",
            "include catalog;\nitem.catalog.",
            "include catalog;\nother.",
        ] {
            assert_eq!(load(doc, None), None, "{doc}");
        }
        for invalid in [
            vec![0xff],
            vec![0],
            vec![b'x'; PREVIEW + 1],
            b"module other;".to_vec(),
        ] {
            fs::write(&module, invalid).unwrap();
            assert_eq!(load(request, None), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn ignores_links_in_module_and_source_paths() {
        let root = crate::files::test_folder("module-links");
        let source = root.join("src");
        let other = root.join("other");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&other).unwrap();
        let file = other.join("catalog.lits");
        fs::write(&file, "global count:i32 = 1;").unwrap();
        std::os::unix::fs::symlink(&other, source.join("link")).unwrap();
        std::os::unix::fs::symlink(&file, source.join("catalog.lits")).unwrap();
        let path = source.join("main.lits");
        for doc in ["include ", "include link."] {
            assert!(
                imports(&Rope::from(doc), doc.len(), &path, &source)
                    .unwrap()
                    .is_empty()
            );
        }
        let doc = "include catalog;\ncatalog.";
        assert!(sibling(&Rope::from(doc), doc.len(), &path, &source, None).is_none());
    }
}
