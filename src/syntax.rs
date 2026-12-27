//! A small lexical colorizer. All positions are UTF-8 byte offsets.
//! It never feeds a compiler or decides whether a program is valid.
use std::ops::Range;

pub type Span = (Range<usize>, &'static str);

pub(crate) const PRIMITIVES: &[&str] = &[
    "bool", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "char", "string",
];

fn is_primitive(word: &str) -> bool {
    PRIMITIVES.contains(&word)
}

fn is_jump_target(rest: &str) -> bool {
    let Some(after_colon) = rest.trim_start().strip_prefix(':') else {
        return false;
    };
    let name = after_colon.trim_start();
    let tail = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let target = &name[..name.len() - tail.len()];
    tail.trim_start().starts_with(';')
        && target.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && is_block_name(target)
}

pub fn control(word: &str) -> bool {
    matches!(word, "if" | "while" | "for" | "foreach" | "switch")
}

fn reserved(word: &str) -> bool {
    control(word)
        || matches!(
            word,
            "and"
                | "break"
                | "case"
                | "const"
                | "continue"
                | "default"
                | "else"
                | "elseif"
                | "end"
                | "entry"
                | "enum"
                | "false"
                | "flags"
                | "fn"
                | "global"
                | "goto"
                | "in"
                | "include"
                | "local"
                | "map"
                | "not"
                | "null"
                | "or"
                | "ref"
                | "return"
                | "self"
                | "static"
                | "class"
                | "true"
                | "void"
        )
}

// Called only on complete identifier tokens. Contextual words, including
// "label", are valid names. No marker declares a variable or jump target.
pub fn is_block_name(word: &str) -> bool {
    word != "_" && !is_primitive(word) && !reserved(word)
}

fn label(word: &str, rest: &str) -> Option<&'static str> {
    Some(match word {
        "label" if is_jump_target(rest) => "keyword",
        "true" | "false" | "null" | "self" => "constant",
        _ if reserved(word) => "keyword",
        "interface" | "impl" | "template" | "multiple" | "module" | "partial" | "abstract"
        | "override" | "create" | "destroy" | "async" | "generator" | "await" | "yield"
        | "spawn" | "all" | "native" => "keyword",
        _ if is_primitive(word) => "type",
        _ if rest.trim_start().starts_with('(') => "function",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Comment,
    String,
    Number,
    Word,
    Symbol,
}

// The colorizer and block editing both use this scanner so that parentheses
// and marker-like text inside raw strings and comments stay invisible.
pub fn tokens(text: &str) -> impl Iterator<Item = (Range<usize>, Kind)> + '_ {
    let bytes = text.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let start = i;
        let ch = *bytes.get(i)?;
        i += 1;
        let kind = match ch {
            b'/' if bytes.get(i) == Some(&b'/') => {
                i += text[i..].find('\n').unwrap_or(bytes.len() - i);
                Kind::Comment
            }
            b'/' if bytes.get(i) == Some(&b'*') => {
                i += 1;
                i += text[i..].find("*/").map_or(bytes.len() - i, |n| n + 2);
                Kind::Comment
            }
            b'r' if text[i..].trim_start_matches('#').starts_with('"') => {
                let hash_end = i + text[i..].find('"').unwrap();
                let end = format!("\"{}", &text[i..hash_end]);
                i = hash_end + 1;
                i += text[i..]
                    .find(&end)
                    .map_or(bytes.len() - i, |n| n + end.len());
                Kind::String
            }
            b'\'' | b'"' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    let b = bytes[i];
                    i += 1;
                    if b == ch {
                        break;
                    }
                    if b == b'\\' && i < bytes.len() {
                        i += 1;
                    }
                }
                Kind::String
            }
            b'0'..=b'9' => {
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'.'))
                {
                    i += 1;
                }
                Kind::Number
            }
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                Kind::Word
            }
            _ => {
                while !text.is_char_boundary(i) {
                    i += 1;
                }
                Kind::Symbol
            }
        };
        Some((start..i, kind))
    })
}

pub fn scan_into(text: &str, base: usize, spans: &mut Vec<Span>) {
    let mut after_control = false;
    let mut after_colon = false;
    for (range, token) in tokens(text) {
        let word = &text[range.clone()];
        let annotation = after_colon;
        if token != Kind::Comment {
            after_colon = after_control && word == ":";
            after_control = token == Kind::Word && control(word);
        }
        let kind = match token {
            Kind::Comment => "comment",
            Kind::String => "string",
            Kind::Number => "number",
            Kind::Word if annotation && is_block_name(word) => "attribute",
            Kind::Word => {
                let Some(style) = label(word, &text[range.end..]) else {
                    continue;
                };
                style
            }
            Kind::Symbol if after_colon => "attribute.delimiter",
            Kind::Symbol => continue,
        };
        spans.push((base + range.start..base + range.end, kind));
    }
}

#[cfg(test)]
pub fn scan(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    scan_into(text, 0, &mut spans);
    spans
}

#[cfg(test)]
mod tests {
    #[test]
    fn contextual_jump_target() {
        let text = "local label:i32 = 1; if:label (label > 0) goto FINISH; if:label end\n\
                    label : FINISH; label(); // label:OLD;\nlabel:i32;";
        let tokens: Vec<_> = super::scan(text)
            .into_iter()
            .filter(|(range, _)| &text[range.clone()] == "label")
            .map(|(_, kind)| kind)
            .collect();
        assert_eq!(tokens, ["attribute", "attribute", "keyword", "function"]);
    }

    #[test]
    fn block_names_are_annotations() {
        let text = "if:check_2 (ready()) if:check_2 end\nlocal next:i32=0;";
        let tokens: Vec<_> = super::scan(text)
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect();
        assert_eq!(
            tokens
                .iter()
                .filter(|t| **t == ("check_2", "attribute"))
                .count(),
            2
        );
        assert_eq!(
            tokens
                .iter()
                .filter(|t| **t == (":", "attribute.delimiter"))
                .count(),
            2
        );
        assert!(tokens.contains(&("ready", "function")));
        assert!(tokens.contains(&("i32", "type")));
    }

    #[test]
    fn only_mark_control_names_and_keep_the_end_keyword_visible() {
        let text =
            "if /* 한 */ : /* 줄 */ ok (a or b) if:ok end\nif end:old\nif:i32 (false) if:_ end";
        let parts: Vec<_> = super::scan(text)
            .into_iter()
            .map(|(r, k)| (&text[r], k))
            .collect();
        assert_eq!(parts.iter().filter(|(_, k)| *k == "attribute").count(), 2);
        assert_eq!(
            parts.iter().filter(|p| **p == ("end", "keyword")).count(),
            3
        );
        assert!(parts.contains(&("or", "keyword")));
        assert!(parts.contains(&("i32", "type")));
        assert!(parts.contains(&("/* 한 */", "comment")));
    }

    #[test]
    fn byte_ranges_do_not_split_multibyte_text() {
        let text = "/* 한글 */ fn main() -> i32\n  io.println(\"별💫 //\"); // 끝";
        let tokens: Vec<_> = super::scan(text)
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect();
        assert_eq!(
            tokens,
            [
                ("/* 한글 */", "comment"),
                ("fn", "keyword"),
                ("main", "function"),
                ("i32", "type"),
                ("println", "function"),
                ("\"별💫 //\"", "string"),
                ("// 끝", "comment")
            ]
        );
        for (end, _) in text.char_indices() {
            for (range, _) in super::scan(&text[..end]) {
                assert!(text.get(range).is_some());
            }
        }
    }

    #[test]
    fn raw_and_unfinished_strings() {
        let code = "r#\"한글 \" if\"# return \"미완성";
        let kinds: Vec<_> = super::scan(code).into_iter().map(|(_, k)| k).collect();
        assert_eq!(kinds, ["string", "keyword", "string"]);
    }
}
