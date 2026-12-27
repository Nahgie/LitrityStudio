//! Local edits for named control blocks. The compiler still validates every
//! document. Never add a synthetic closing line to the analysis overlay.
use crate::{
    Studio,
    files::language,
    syntax::{self, Kind},
};
use gpui_kit::{
    Context, EntityInputHandler, Focusable, Window,
    component::input::{Enter, Rope, RopeExt},
};
use std::ops::Range;

// Use the same bound as the editor highlighter. Ordinary keys never scan a
// document here. An explicit block edit holds no persistent syntax tree.
const LIMIT: usize = crate::highlight::LIMIT;

struct Marker<'a> {
    keyword: &'a str,
    start: usize,
    colon: Option<usize>,
    name: Option<Range<usize>>,
    next: &'a str,
}

fn markers(source: &str) -> impl Iterator<Item = Marker<'_>> {
    let mut tokens = syntax::tokens(source)
        .filter(|(_, k)| *k != Kind::Comment)
        .peekable();
    std::iter::from_fn(move || {
        while let Some((range, kind)) = tokens.next() {
            if kind != Kind::Word || !syntax::control(&source[range.clone()]) {
                continue;
            }
            let colon = tokens
                .next_if(|(r, _)| &source[r.clone()] == ":")
                .map(|(r, _)| r.end);
            // Consume a partial closing name even when its prefix is a
            // keyword. "if:in end" must still close the inner editing scope.
            let name = colon.and_then(|_| {
                tokens
                    .next_if(|(r, k)| *k == Kind::Word && &source[r.clone()] != "end")
                    .map(|(r, _)| r)
            });
            let next = tokens.peek().map_or("", |(r, _)| &source[r.clone()]);
            return Some(Marker {
                keyword: &source[range.clone()],
                start: range.start,
                colon,
                name,
                next,
            });
        }
        None
    })
}

fn indentation(source: &str, at: usize) -> Option<&str> {
    let prefix = &source[source[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    (prefix.len() <= 512 && prefix.bytes().all(|b| matches!(b, b' ' | b'\t'))).then_some(prefix)
}

// Count anonymous blocks too. A name in a different branch, an earlier
// function or a more distant block is never a variable completion.
fn enclosing<'a>(source: &'a str, keyword: &str) -> Option<Marker<'a>> {
    let mut stack = Vec::new();
    for m in markers(source) {
        if m.next == "(" {
            stack.push(m);
        } else if m.next == "end" {
            if stack.last().is_some_and(|p| p.keyword == m.keyword) {
                stack.pop();
            } else {
                stack.clear();
            }
        }
    }
    stack.pop().filter(|m| {
        m.keyword == keyword
            && m.name
                .as_ref()
                .is_some_and(|r| syntax::is_block_name(&source[r.clone()]))
    })
}

fn has_close(tail: &str, keyword: &str, indent: &str) -> bool {
    let mut depth = 0;
    for m in markers(tail).filter(|m| m.keyword == keyword) {
        match m.next {
            "(" => depth += 1,
            "end" if depth == 0 => {
                // A less-indented closer belongs to an outer block. Leave any
                // same-level close intact, even if its name needs correction.
                return indentation(tail, m.start).is_none_or(|i| i.len() >= indent.len());
            }
            "end" => depth -= 1,
            _ => {}
        }
    }
    false
}

// This lookahead only runs when explicitly expanding a control snippet.
pub(crate) fn closing_ahead(text: &Rope, at: usize, keyword: &str, indent: &str) -> bool {
    if text.len() - at > 32 * 1024 {
        // Avoid duplicating a distant closer.
        return true;
    }
    has_close(&text.slice(at..text.len()).to_string(), keyword, indent)
}

fn complete_header(rest: &str) -> bool {
    let mut depth = 0;
    let mut opened = false;
    for (range, kind) in syntax::tokens(rest) {
        let token = &rest[range.clone()];
        if kind == Kind::Comment {
            if token.starts_with("/*") && !token.ends_with("*/") {
                return false;
            }
            continue;
        }
        if depth == 0 && (opened || token != "(") {
            return false;
        }
        match token {
            "(" => {
                depth += 1;
                opened = true;
            }
            ")" => {
                depth -= 1;
                if depth == 0 && rest[range.end..].contains('\n') {
                    return false;
                }
            }
            _ => {}
        }
    }
    opened && depth == 0
}

#[derive(Debug, PartialEq)]
struct Edit {
    insert: String,
    cursor: usize,
    indent: Option<String>,
}

fn plan(source: &str, at: usize, unit: &str, start: usize) -> Option<Edit> {
    let prefix = source.get(..at)?;
    let tail = &source[at..];
    if (!tail.is_empty() && !tail.starts_with('\n')) || prefix.ends_with('\n') {
        return None;
    }
    let header = prefix.get(start..)?;
    let marker = markers(header).last()?;
    let indent = indentation(header, marker.start)?;
    if marker.colon.is_none() {
        let condition = header[marker.start + marker.keyword.len()..].trim();
        let closer = tail.strip_prefix("\n\n")?.lines().next()?;
        if !complete_header(condition) || closer != format!("{indent}{} end", marker.keyword) {
            return None;
        }
        return Some(Edit {
            insert: String::new(),
            cursor: at + 1,
            indent: Some(format!("{indent}{unit}")),
        });
    }
    let name = marker.name?;
    let rest = &header[name.end..];
    let short = rest.trim().is_empty();
    if (short && rest.contains('\n')) || (!short && !complete_header(rest)) {
        return None;
    }
    let keyword = marker.keyword;
    let annotation = &header[name];
    if !syntax::is_block_name(annotation) {
        return None;
    }
    let before = &prefix[..start + marker.start];
    if short
        && before.contains(annotation)
        && let Some(open) = enclosing(before, keyword)
        && indentation(prefix, open.start) == Some(indent)
        && open.name.is_some_and(|r| &prefix[r] == annotation)
    {
        return Some(Edit {
            insert: " end".into(),
            cursor: at + 4,
            indent: None,
        });
    }
    let existing = tail.contains(keyword) && has_close(tail, keyword, indent);
    let mut insert = String::new();
    if short {
        if !prefix.ends_with([' ', '\t']) {
            insert.push(' ');
        }
        insert.push_str("()");
    }
    // The blank body is always empty in the document. Re-entering an
    // existing scaffold also preserves any whitespace the user already typed.
    let blank = existing
        .then(|| tail.strip_prefix('\n')?.split_once('\n').map(|v| v.0))
        .flatten()
        .filter(|s| s.bytes().all(|b| matches!(b, b' ' | b'\t')));
    let cursor = if short {
        at + insert.len() - 1
    } else {
        at + 1 + blank.map_or(0, str::len)
    };
    if blank.is_none() {
        insert.push('\n');
    }
    if !existing {
        insert.push_str(&format!("\n{indent}{keyword}:{annotation} end"));
    }
    let indent = (!short && blank.is_none_or(str::is_empty)).then(|| format!("{indent}{unit}"));
    Some(Edit {
        insert,
        cursor,
        indent,
    })
}

// A hand-written declaration or loop needs no explicit completion command.
// Only synthesize a close at EOF or directly before an enclosing block ends.
// Do not wrap pre-existing statements or insert a second closing line.
fn typed_header(line: &str, tail: &str, at: usize, unit: &str) -> Option<Edit> {
    if line.len() > 2048 || tail.len() > 32 * 1024 {
        return None;
    }
    let head = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - head.len()];
    let following = tail.lines().find(|s| !s.trim().is_empty()).unwrap_or("");
    if !following.is_empty()
        && (!following.trim_end().ends_with(" end")
            || following.len() - following.trim_start().len() >= indent.len())
    {
        return None;
    }
    let mut words = syntax::tokens(head).map(|(r, kind)| (&head[r], kind));
    let first = words.next()?.0;
    let end = if syntax::control(first) {
        let rest = head[first.len()..].trim();
        if !complete_header(rest)
            || !rest.ends_with(')')
            || rest[1..rest.len() - 1].trim().is_empty()
        {
            return None;
        }
        first
    } else {
        let mut curr = first;
        while matches!(
            curr,
            "global" | "local" | "entry" | "async" | "generator" | "static" | "override" | "const"
        ) {
            curr = words.next()?.0;
        }
        if curr != "fn" {
            return None;
        }
        let (name, kind) = words.next()?;
        if kind != Kind::Word || !syntax::is_block_name(name) || words.next()?.0 != "(" {
            return None;
        }
        let mut depth = 1;
        let mut returns = false;
        for (token, kind) in words {
            if kind == Kind::Comment || matches!(token, ";" | "end" | "=") {
                return None;
            }
            if depth == 0 {
                if !returns && !matches!(token, "-" | "->") {
                    return None;
                }
                returns = true;
            }
            match token {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            if depth < 0 {
                return None;
            }
        }
        if depth != 0 || head.trim_end().ends_with(['-', '>']) {
            return None;
        }
        name
    };
    Some(Edit {
        insert: format!("\n\n{indent}{end} end"),
        cursor: at + 1,
        indent: Some(format!("{indent}{unit}")),
    })
}

impl Studio {
    pub(super) fn enter_block(&mut self, action: &Enter, w: &mut Window, cx: &mut Context<Self>) {
        if !action.shift
            && !action.secondary
            && self.commit_suggestion(crate::assist::Accept::Enter, w, cx)
        {
            cx.stop_propagation();
            return;
        }
        self.leave_soft_menu(w, cx);
        if action.shift
            || action.secondary
            || !self.prefs.assistance
            || self.settings.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return;
        };
        if language(&tab.doc.path) != "Litrity" || !tab.editor.focus_handle(cx).is_focused(w) {
            return;
        }
        let editor = tab.editor.read(cx);
        let text = editor.text();
        let at = editor.cursor();
        if at == 0
            || text.len() > LIMIT
            || editor.is_composing()
            || editor.completion_items().open
            || !editor.selected_range().is_empty()
            || editor.selections().len() != 1
            || (at < text.len() && text.char_at(at) != Some('\n'))
        {
            return;
        }
        let row = text.offset_to_point(at).row;
        let line = text.slice_line(row);
        if !line.chars().any(|c| matches!(c, ':' | ')')) {
            return;
        }
        let unit = if self.prefs.tabs {
            "\t".to_owned()
        } else {
            " ".repeat(self.prefs.width)
        };
        let source = text.to_string();
        let start = tab
            .hints
            .control_start(&source, text.line_start_offset(row)..at);
        let line_start = text.line_start_offset(row);
        let Some(edit) = plan(&source, at, &unit, start).or_else(|| {
            let header = &source[line_start..at];
            let keyword = at - header.trim_start().len();
            if tab.hints.silent(keyword) {
                return None;
            }
            typed_header(header, &source[at..], at, &unit)
        }) else {
            return;
        };
        tab.editor.update(cx, |e, cx| {
            if !edit.insert.is_empty() {
                e.replace_text_in_range(None, &edit.insert, w, cx);
            }
            e.set_selected_range(edit.cursor..edit.cursor, cx);
            if let Some(indent) = edit.indent {
                e.set_virtual_indent(indent, cx);
            }
        });
        cx.stop_propagation();
    }
}

pub struct Pair {
    pub target: Option<Range<usize>>,
    pub has_end: bool,
}

// Called on completion and definition requests. A control name does not
// introduce a symbol. Returning a Pair with no target keeps symbol suggestions
// out of an opening annotation and an unmatched close.
pub fn pair(text: &Rope, word: Range<usize>) -> Option<Pair> {
    if text.len() > LIMIT {
        return None;
    }
    // Rule out ordinary type separators before materializing the document.
    // Keep the full marker scan for comments or actual control keywords.
    let mut before = text
        .chars_at(word.start)
        .reversed()
        .take(256)
        .enumerate()
        .skip_while(|(_, c)| c.is_ascii_whitespace());
    match before.next() {
        Some((_, '/')) => {}
        Some((_, ':')) => {
            let mut bytes = before
                .skip_while(|(_, c)| c.is_ascii_whitespace())
                .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_');
            if let Some((last, _)) = bytes.next() {
                let end = word.start - last;
                let size = 1 + bytes.take(7).count();
                if size > 7 || !syntax::control(&text.slice(end - size..end).to_string()) {
                    return None;
                }
            }
        }
        _ => return None,
    }
    let source = text.to_string();
    // A partially typed name can itself be a keyword (e.g. "in" in
    // "inner"). Only parse the complete tokens on either side of the edit.
    let marker = markers(&source[..word.start]).last()?;
    marker.colon?;
    if marker.name.is_some() || !marker.next.is_empty() {
        return None;
    }
    let suffix = &source[word.end..];
    let next = syntax::tokens(suffix)
        .find(|(_, kind)| *kind != Kind::Comment)
        .map_or("", |(range, _)| &suffix[range]);
    let has_end = next == "end";
    let target = if next == "(" || next == ":" {
        None
    } else {
        enclosing(&source[..marker.start], marker.keyword).and_then(|m| m.name)
    };
    Some(Pair { target, has_end })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(code: &str, unit: &str) -> String {
        let mut text = code.to_owned();
        let cursor = text.find('|').unwrap();
        text.remove(cursor);
        if let Some(edit) = plan(&text, cursor, unit, 0) {
            text.insert_str(cursor, &edit.insert);
            text.insert(edit.cursor, '|');
        } else {
            text.insert(cursor, '|');
        }
        text
    }

    #[test]
    fn single_line_scan_preserves_outer_scope_and_absolute_offsets() {
        for (before, line, tail) in [
            ("// 📚", "\tif:ready (ok)", ""),
            ("if:outer (ok)", "  if:inner", "\nif:outer end"),
            ("if:outer (ok)", "if:outer", ""),
            ("if:outer (ok)", "  if:outer (a)", "\nif:outer end"),
            ("while:find (ok)", "\tif:ready (ok)", "\n\tif:ready end"),
        ] {
            let source = format!("{before}\n{line}{tail}");
            let start = before.len() + 1;
            let at = start + line.len();
            let edit = plan(&source, at, "\t", start).unwrap();
            assert_eq!(Some(edit), plan(&source, at, "\t", 0));
        }
    }

    #[test]
    fn shorthand_and_headers_keep_the_name_and_indentation() {
        for (word, expr) in [
            ("if", "ok"),
            ("while", "ready()"),
            ("for", "i:i32=0; i<4; i++"),
            ("foreach", "item in items"),
            ("switch", "classify(id)"),
        ] {
            let marker = format!("{word}:ready_2");
            assert_eq!(
                apply(&format!("\t{marker}|"), "\t"),
                format!("\t{marker} (|)\n\n\t{marker} end")
            );
            let header = format!("  {marker} ({expr})");
            assert_eq!(
                apply(&format!("{header}|"), "  "),
                format!("{header}\n|\n  {marker} end")
            );
        }
        let line = "if /* 주석 */ : label (test(r#\"💫)\"#, /* ) */\n    \"한글\")) // 준비";
        assert_eq!(
            apply(&format!("{line}|"), "    "),
            format!("{line}\n|\nif:label end")
        );
    }

    #[test]
    fn repeated_enter_nested_and_existing_closers() {
        assert_eq!(
            apply("if:ok (x)|\n    \nif:ok end", "    "),
            "if:ok (x)\n    |\nif:ok end"
        );
        assert_eq!(
            apply("if:ok (x)|\nif:ok end", "    "),
            "if:ok (x)\n|\nif:ok end"
        );
        assert_eq!(
            apply("if:ok (x)|\n    if:ok (y) if:ok end\nif:ok end", "  "),
            "if:ok (x)\n|\n    if:ok (y) if:ok end\nif:ok end"
        );
        assert_eq!(
            apply("if:ok (x)\n  if:ok (y)|\nif:ok end", "  "),
            "if:ok (x)\n  if:ok (y)\n|\n  if:ok end\nif:ok end"
        );
        assert_eq!(apply("if:ok (x)\nif:ok|", "  "), "if:ok (x)\nif:ok end|");
        assert_eq!(
            apply("if:ok (x)|\nif:other end", "  "),
            "if:ok (x)\n|\nif:other end"
        );
    }

    #[test]
    fn body_indent_is_only_a_caret_hint() {
        let src = "\tif:ready (ok)";
        for suffix in ["", "\n\n\tif:ready end", "\n\tif:ready end"] {
            let edit = plan(&format!("{src}{suffix}"), src.len(), "\t", 0).unwrap();
            assert_eq!(edit.indent.as_deref(), Some("\t\t"));
            assert_eq!(edit.cursor, src.len() + 1);
            assert!(!edit.insert.contains("\t\t"));
        }
    }

    #[test]
    fn no_unrelated_edits_or_incomplete_conditions() {
        for code in [
            "// if:fake (ok)|",
            "/* before\nif:fake (ok)|\n*/",
            "r#\"abc\nif:fake (x)|\n\"#",
            "if (ready)|",
            "elseif:fake (ok)|",
            "else:fake|",
            "if:ready end|",
            "if end:ready|",
            "case:ready|",
            "default:ready|",
            "if:bad (test(x)|",
            "if:ready (x) /* |",
            "if:ok (x) return 0;|",
            "if:ok (x)| trailing",
            "if:ok:two (x)|",
            "if:ok:two|",
            "if:end (ok)|",
            "if:_ (ok)|",
            "if:i32 (ok)|",
            "if:9bad|",
            "if:한글|",
            "if:ok (true)\n// 분기:|",
            "label:ready;|",
            "io.println(\"if:name\")|",
        ] {
            assert_eq!(apply(code, "  "), code);
        }
    }

    #[test]
    fn manual_headers_close_only_at_safe_boundaries() {
        let plan = |header: &str, tail: &str| typed_header(header, tail, header.len(), "    ");
        for (head, end) in [
            ("if (count > 0)", "if"),
            ("while (test())", "while"),
            ("global fn run() -> i32", "run"),
            ("entry fn main() -> i32", "main"),
        ] {
            assert_eq!(plan(head, "").unwrap().insert, format!("\n\n{end} end"));
        }
        for header in [
            "if (",
            "if ()",
            "if (true) return 0;",
            "foo()",
            "// if (true)",
            "fn run(a",
            "fn main() ->",
        ] {
            assert!(plan(header, "").is_none(), "{header}");
        }
        assert!(plan("    if (ready)", "\n        return;\n    if end").is_none());
        assert!(plan("    if (ready)", "\n    if end").is_none());
        assert!(plan("    if (ready)", "\nmain end").is_some());
    }
    #[test]
    fn pair_is_local_to_the_innermost_matching_control() {
        let source = "// 한글📚\nif:outer (a)\n  if:inner (b)\n    io.println(\"if:x end\");\n  if:in end\nif:outer end";
        let r = source.find(":in end").unwrap() + 1;
        let result = pair(&Rope::from(source), r..r + 2).unwrap();
        assert!(result.has_end);
        assert_eq!(&source[result.target.unwrap()], "inner");
        let r = source.rfind("outer").unwrap();
        let result = pair(&Rope::from(source), r..r + 5).unwrap();
        assert_eq!(result.target.unwrap().start, source.find("outer").unwrap());
        let source = "if:ok (x)\nif: end";
        let r = source.rfind(':').unwrap() + 1;
        let result = pair(&Rope::from(source), r..r).unwrap();
        assert!(result.has_end);
        assert_eq!(&source[result.target.unwrap()], "ok");
        let source = "if:in (x)\nif:";
        assert!(
            pair(&Rope::from(source), source.len()..source.len())
                .unwrap()
                .target
                .is_none()
        );
        let source = "if:ok (x) while (y)\nif:";
        assert!(
            pair(&Rope::from(source), source.len()..source.len())
                .unwrap()
                .target
                .is_none()
        );
    }
}
