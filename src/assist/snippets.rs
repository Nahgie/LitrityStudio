//! A short-lived sequence of editable ranges. The editor's multiple selections
//! link a definition and its end marker without rewriting the buffer on typing.
use super::{Assist, EditorState, InputEditsEvent, RopeExt, Studio};
use gpui_kit::{Context, Focusable, Window};
use lsp_types::{CompletionItem, CompletionItemKind as Kind};
use std::ops::Range;

const NAMES: &[&str] = &[
    "entry",
    "main",
    "fn",
    "async",
    "generator",
    "class",
    "interface",
    "enum",
    "local",
    "const",
    "for",
    "foreach",
    "switch",
    "if",
    "while",
    "return",
];

#[derive(Default, Clone, Copy)]
pub(super) struct Shapes(u32);

impl Shapes {
    pub(super) fn matching(allowed: impl Fn(&str) -> bool) -> Self {
        Self(
            NAMES
                .iter()
                .enumerate()
                .fold(0, |set, (i, name)| set | ((allowed(name) as u32) << i)),
        )
    }
    fn contains(self, label: &str) -> bool {
        NAMES
            .iter()
            .position(|&s| s == label)
            .is_some_and(|pos| self.0 & (1 << pos) != 0)
    }
}

impl Assist {
    pub(crate) fn expands(&self, item: &CompletionItem, editor: &EditorState) -> bool {
        let Some(start) = editor.completion_items().trigger_start_offset else {
            return false;
        };
        let at = editor.cursor();
        if !self.shapes.contains(&item.label)
            || !(item.kind == Some(Kind::KEYWORD) || item.label == "main" && super::callable(item))
            || !matches!(editor.text().char_at(at), None | Some('\n'))
        {
            return false;
        }
        let text = editor.text();
        let line = text.line_start_offset(text.offset_to_point(start).row);
        if start - line > 512 {
            return false;
        }
        let before = text.slice(line..start).to_string();
        before.trim().is_empty()
            || matches!(
                item.label.as_str(),
                "fn" | "class" | "main" | "async" | "generator" | "enum" | "interface"
            ) && before.split_whitespace().all(|s| {
                matches!(
                    s,
                    "global"
                        | "local"
                        | "const"
                        | "override"
                        | "static"
                        | "async"
                        | "generator"
                        | "entry"
                        | "fn"
                        | "partial"
                        | "flags"
                )
            })
    }

    pub(crate) fn field_progress(&self) -> Option<(usize, usize)> {
        let session = self.fields.as_ref()?;
        Some((session.index + 1, session.groups.len() - 1))
    }
}

// Numbered fields are visited in order. Zero marks the final caret. A repeated
// number means that both instances are edited by the same keystroke.
fn pattern(label: &str, prefix: &str) -> Option<&'static str> {
    Some(match label {
        "entry" => "entry fn main() -> i32\n\treturn #10#;#0#\nmain end",
        "main" => "main() -> i32\n\treturn #10#;#0#\nmain end",
        "fn" if prefix.trim() == "entry" => "fn main() -> i32\n\treturn #10#;#0#\nmain end",
        "fn" if prefix.trim_end().ends_with("generator") => {
            "fn #1values#(#2#) -> #3i32#\n#0#\n#1values# end"
        }
        "fn" => "fn #1work#(#2#) -> #3void#\n#0#\n#1work# end",
        "async" => "async fn #1work#(#2#) -> #3void#\n#0#\n#1work# end",
        "generator" => "generator fn #1values#(#2#) -> #3i32#\n#0#\n#1values# end",
        "class" => "class #1Item#\n#0#\n#1Item# end",
        "interface" => "interface #1Item#\n#0#\n#1Item# end",
        "enum" => "enum #1State# -> #2i32#\n\t#3Ready##0#\n#1State# end",
        "local" => "local #1value#:#2# = #3#;#0#",
        "const" => "const #1value#:#2# = #3#;#0#",
        "return" => "return #1#;#0#",
        "for" => "for (#1i#:i32 = #20#; #1i# < #3count#; #1i#++)\n#0#\nfor end",
        "foreach" => "foreach (#1item# in #2items#)\n#0#\nforeach end",
        "switch" => "switch (#1#)\n\tcase #20#:\n#0#\nswitch end",
        "if" => "if (#1#)\n#0#\nif end",
        "while" => "while (#1#)\n#0#\nwhile end",
        _ => return None,
    })
}

pub(super) struct Expansion {
    pub value: String,
    pub fields: Fields,
}

impl Expansion {
    pub(super) fn new(label: &str, prefix: &str, indent: &str, unit: &str) -> Option<Self> {
        let raw = pattern(label, prefix)?;
        let mut value = String::new();
        let mut groups: Vec<Vec<Range<usize>>> = vec![vec![]; 4];
        for (n, part) in raw.split('#').enumerate() {
            if n % 2 == 0 {
                for ch in part.chars() {
                    match ch {
                        '\t' => {
                            if value.ends_with('\n') {
                                value.push_str(indent);
                            }
                            value.push_str(unit)
                        }
                        '\n' => value.push('\n'),
                        _ => {
                            if value.ends_with('\n') {
                                value.push_str(indent);
                            }
                            value.push(ch)
                        }
                    }
                }
            } else {
                let id = (part.as_bytes()[0] - b'0') as usize;
                let start = value.len();
                value.push_str(&part[1..]);
                groups[id].push(start..value.len());
            }
        }
        groups.rotate_left(1);
        groups.retain(|v| !v.is_empty());
        let end_indent = if label == "switch" {
            format!("{indent}{unit}{unit}")
        } else {
            format!("{indent}{unit}")
        };
        Some(Self {
            value,
            fields: Fields {
                groups,
                index: 0,
                end_indent,
                pending: None,
            },
        })
    }
}

pub(super) struct Fields {
    groups: Vec<Vec<Range<usize>>>,
    index: usize,
    end_indent: String,
    pending: Option<usize>,
}

impl Fields {
    pub(super) fn caret(&self) -> usize {
        self.groups[0][0].start
    }

    pub(super) fn begin(&mut self, offset: usize, end: usize) {
        for range in self.groups.iter_mut().flatten() {
            range.start += offset;
            range.end += offset;
        }
        self.pending = Some(end);
    }
    pub(super) fn select(&self, editor: &mut EditorState, cx: &mut Context<EditorState>) {
        let stops = &self.groups[self.index];
        editor.set_selections(stops.iter().map(|r| (r.clone(), false)).collect(), cx);
        if self.index + 1 == self.groups.len() {
            editor.set_virtual_indent(self.end_indent.clone(), cx);
        }
    }
    fn contains(&self, e: &EditorState) -> bool {
        let here = e.selected_range();
        self.groups[self.index]
            .iter()
            .any(|r| r.start <= here.start && here.end <= r.end)
    }
    // Each input edit is expressed in the coordinates of the preceding rope.
    // Any edit outside the active placeholders (including undo) ends the session.
    pub(super) fn update(&mut self, event: &InputEditsEvent) -> bool {
        for (edit, after) in event.edits() {
            if self.pending.take() == Some(edit.new_end_byte) {
                continue;
            }
            let (start, end) = (edit.start_byte, edit.old_end_byte);
            let delta = edit.new_end_byte as isize - end as isize;
            let Some(hit) = self.groups[self.index]
                .iter()
                .position(|r| r.start <= start && end <= r.end)
            else {
                return false;
            };
            for (i, group) in self.groups.iter_mut().enumerate() {
                for (j, r) in group.iter_mut().enumerate() {
                    if (i, j) == (self.index, hit) {
                        r.end = r.end.saturating_add_signed(delta);
                    } else if r.start >= end {
                        r.start = r.start.saturating_add_signed(delta);
                        r.end = r.end.saturating_add_signed(delta);
                    }
                    if r.start > r.end || r.end > after.len() {
                        return false;
                    }
                }
            }
        }
        true
    }
}

impl Studio {
    // Let normal punctuation navigate a template. Only step over punctuation
    // already present between adjacent fields, never swallow an expression.
    pub(crate) fn field_separator(
        &mut self,
        ch: char,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(ch, '(' | ':' | '=' | ';') {
            return false;
        }
        let Some(fields) = self.assist.fields.as_ref() else {
            return false;
        };
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return false;
        };
        let e = tab.editor.read(cx);
        let current = &fields.groups[fields.index];
        let next = fields.groups[fields.index + 1][0].start;
        let from = current[0].end;
        if next <= from
            || next - from > 3
            || next > e.text().len()
            || !e.selected_range().is_empty()
            || !current.iter().any(|f| f.end == e.cursor())
            || !e
                .text()
                .slice(from..next)
                .to_string()
                .trim()
                .chars()
                .eq([ch])
        {
            return false;
        }
        self.advance_field(false, w, cx)
    }

    pub(crate) fn advance_field(
        &mut self,
        back: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.assist.fields.as_ref() else {
            return false;
        };
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return false;
        };
        let e = tab.editor.read(cx);
        if !tab.editor.focus_handle(cx).is_focused(w)
            || !e.is_editable()
            || e.is_composing()
            || self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
        {
            return false;
        }
        if !session.contains(e) {
            self.assist.fields = None;
            cx.notify();
            return false;
        }
        let editor = tab.editor.clone();
        self.close_choices(w, cx);
        let fields = self.assist.fields.as_mut().unwrap();
        fields.index = if back {
            fields.index.saturating_sub(1)
        } else {
            fields.index + 1
        };
        let last = fields.index + 1 == fields.groups.len();
        let empty = fields.groups[fields.index][0].is_empty();
        editor.update(cx, |e, cx| fields.select(e, cx));
        if last {
            self.assist.fields = None;
        }
        if empty {
            self.offer_completions(true, w, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn end_fields(&mut self, cx: &mut Context<Self>) {
        if self.assist.fields.take().is_some() {
            if let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) {
                tab.editor.update(cx, |e, cx| {
                    if e.selections().len() > 1 {
                        let at = e.selections().iter().map(|(r, _)| r.end).min().unwrap();
                        e.set_selected_range(at..at, cx);
                    }
                });
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_shape_has_ordered_stops_and_linked_names() {
        for label in NAMES {
            let exp = Expansion::new(label, "", "    ", "  ").unwrap();
            let groups = &exp.fields.groups;
            assert!(
                groups.len() >= 2 && groups.last().unwrap()[0].is_empty(),
                "{label}"
            );
            for group in groups {
                let name = &exp.value[group[0].clone()];
                for span in group {
                    assert_eq!(name, &exp.value[span.clone()]);
                }
            }
            assert!(
                exp.value
                    .lines()
                    .all(|line| line.is_empty() || !line.trim().is_empty())
            );
            assert!(!exp.value.contains('#'));
        }
        let form = Expansion::new("fn", "entry ", "", "    ").unwrap();
        assert_eq!(form.value, "fn main() -> i32\n    return 0;\nmain end");
        let form = Expansion::new("for", "\t", "\t", "\t").unwrap();
        assert_eq!(form.fields.groups[0].len(), 3);
        assert!(form.value.ends_with("\n\n\tfor end"));
    }
}
