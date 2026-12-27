//! File names and positions at the Studio / Core boundary.
//! Storage uses UTF-8 byte offsets, the wire uses UTF-16 and GPUI uses
//! Unicode scalar indices for display positions. Never treat them as equal.
use crate::changes::Edges;
use gpui_kit::component::input::{Rope, RopeExt};
use lsp_types::{Position, Range};
use serde_json::{Value, json};
use std::fmt::Write;
use std::path::{Component, Path, PathBuf};

pub(super) fn file_uri(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let source = crate::debugger::source_path(path).ok()?;
    #[cfg(windows)]
    let source = source.replace('\\', "/");
    let mut uri = String::from("file://");
    #[cfg(windows)]
    let source = if let Some(unc) = source.strip_prefix("//") {
        unc
    } else {
        uri.push('/');
        &source
    };
    for byte in source.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:-_.~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").ok()?;
        }
    }
    (uri.len() <= 65536).then_some(uri)
}

// Accept only canonical, project-local paths emitted by Core. In particular,
// a definition result must never open a browser, a shell or a network path.
// Document::load rechecks canonical containment before actually opening it.
pub(super) fn local_path(root: &Path, uri: &str) -> Option<PathBuf> {
    if uri.len() > 65536 {
        return None;
    }
    let prefix = file_uri(root)?;
    let suffix = uri
        .strip_prefix(prefix.trim_end_matches('/'))?
        .strip_prefix('/')?;
    let mut path = root.to_owned();
    for part in suffix.split('/') {
        let mut bytes = Vec::with_capacity(part.len());
        let mut iter = part.bytes();
        while let Some(byte) = iter.next() {
            let value = if byte == b'%' {
                let hi = char::from(iter.next()?).to_digit(16)?;
                let lo = char::from(iter.next()?).to_digit(16)?;
                (hi * 16 + lo) as u8
            } else {
                byte
            };
            if matches!(value, b'/' | b'\\' | 0 | b'\n' | b'\r') || (cfg!(windows) && value == b':')
            {
                return None;
            }
            bytes.push(value);
        }
        let part = std::str::from_utf8(&bytes).ok()?;
        if !matches!(
            Path::new(part).components().next(),
            Some(Component::Normal(_))
        ) {
            return None;
        }
        path.push(part);
    }
    if !matches!(path.extension()?.to_str()?, "lits" | "litsproj") || file_uri(&path)? != uri {
        return None;
    }
    Some(path)
}

pub(super) fn position(text: &Rope, offset: usize) -> Option<Position> {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    let point = text.offset_to_point(offset);
    let line = text.slice_line(point.row);
    if point.column > line.len() {
        return None;
    }
    Some(Position::new(
        point.row as u32,
        line.byte_to_utf16_idx(point.column) as u32,
    ))
}

pub(super) fn scalar(text: &Rope, offset: usize) -> Position {
    let point = text.offset_to_point(offset);
    let line = text.slice_line(point.row);
    Position::new(
        point.row as u32,
        line.byte_to_char_idx(point.column.min(line.len())) as u32,
    )
}

fn display(text: &Rope, pos: Position) -> Option<Position> {
    if pos.line as usize >= text.lines_len() {
        return None;
    }
    let line = text.slice_line(pos.line as usize);
    let units = pos.character as usize;
    if units > line.len_utf16() {
        return None;
    }
    let byte = line.utf16_to_byte_idx(units);
    if line.byte_to_utf16_idx(byte) != units {
        return None;
    }
    Some(Position::new(pos.line, line.byte_to_char_idx(byte) as u32))
}

pub(super) fn display_range(text: &Rope, range: Range) -> Option<Range> {
    (range.start <= range.end).then_some(())?;
    Some(Range::new(
        display(text, range.start)?,
        display(text, range.end)?,
    ))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Delta {
    pub base: i32,
    pub edges: Edges,
}

impl Delta {
    pub fn change(self, old: &Rope, next: &Rope) -> Option<Value> {
        let end = old.len().checked_sub(self.edges.suffix)?;
        let new_end = next.len().checked_sub(self.edges.suffix)?;
        if self.edges.prefix > end
            || self.edges.prefix > new_end
            || !next.is_char_boundary(self.edges.prefix)
            || !next.is_char_boundary(new_end)
        {
            return None;
        }
        let range = Range::new(position(old, self.edges.prefix)?, position(old, end)?);
        Some(json!({"range": range, "text": next.slice(self.edges.prefix..new_end).to_string()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_utf8_names_are_bijective_and_reject_escapes() {
        let root = crate::files::test_folder("uri").join("자료 #1 💫");
        let path = root.join("src").join("a+b%.lits");
        let uri = file_uri(&path).unwrap();
        assert!(uri.contains("%20%231%20%F0%9F%92%AB/src/a%2Bb%25.lits"));
        assert_eq!(local_path(&root, &uri), Some(path));
        for bad in [
            "../a.lits",
            "%2e%2e/x.lits",
            "a%2Fb.lits",
            "%00.lits",
            "%99.lits",
            "a.lits?open",
            "file.exe",
            "C%3A%5Ca.lits",
            "/a.lits",
        ] {
            assert!(local_path(&root, &format!("{}/{bad}", file_uri(&root).unwrap())).is_none());
        }
        assert!(local_path(&root, "https://example.com/a.lits").is_none());
    }
    #[test]
    fn multi_edit_coordinates_survive_korean_surrogates_and_crlf() {
        let a = Rope::from("한\r\n💫카own\nabc");
        let b = Rope::from("한\r\n💫카값\nab끝");
        let start = "한\r\n💫카".len();
        let mut delta = Delta {
            base: 1,
            edges: Edges {
                prefix: start,
                suffix: 4,
            },
        };
        delta.edges.combine(Edges {
            prefix: b.len() - 3,
            suffix: 0,
        });
        let edit = delta.change(&a, &b).unwrap();
        assert_eq!(
            edit["range"],
            json!({"start":{"line":1,"character":3},"end":{"line":2,"character":3}})
        );
        assert_eq!(edit["text"], "값\nab끝");
        assert_eq!(display(&a, Position::new(1, 3)), Some(Position::new(1, 2)));
        assert_eq!(display(&a, Position::new(1, 1)), None);
        for offset in 0..=a.len() {
            if let Some(p) = position(&a, offset) {
                assert_eq!(display(&a, p), Some(scalar(&a, offset)));
            }
        }
    }
}
