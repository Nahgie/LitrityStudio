use crate::syntax;
use gpui_kit::{
    Context, HighlightStyle, SharedString, Window,
    component::input::{
        EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope, RopeExt,
    },
};
use std::{borrow::Cow, cell::RefCell, ops::Range, rc::Rc};

pub(super) const LIMIT: usize = 128 * 1024;

// The editor and the theme preview use the same pair. The stock theme can
// assign “attribute” and “keyword” the same color, or omit “attribute”.
pub(crate) fn control_colors(dark: bool) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
    let (keyword, annotation) = if dark {
        (0xadc1ff, 0xffce78)
    } else {
        (0x404ca3, 0x914809)
    };
    (
        gpui_kit::rgb(keyword).into(),
        gpui_kit::rgb(annotation).into(),
    )
}

pub(crate) fn palette(theme: &mut gpui_kit::component::Theme, dark: bool) {
    let (keyword, annotation) = control_colors(dark);
    let syntax = &mut std::sync::Arc::make_mut(&mut theme.highlight_theme)
        .style
        .syntax;
    // GPUI exposes its theme style via the serialized theme format. This
    // runs once per theme change, outside the highlighter and paint pass.
    let ink = |color| {
        serde_json::from_value(serde_json::json!({ "color": color })).expect("valid theme color")
    };
    syntax.keyword = Some(ink(keyword));
    syntax.attribute = Some(ink(annotation));
}

#[derive(Clone, Default)]
pub struct Hints(Rc<RefCell<Vec<syntax::Span>>>);

impl Hints {
    // Start the marker scan on this line only if the highlighter already
    // recognized a control keyword here. A spanning comment or raw literal
    // would be the first intersecting span instead. Fall back to offset zero
    // for multiline headers and when no highlighting is available.
    pub fn control_start(&self, source: &str, line: Range<usize>) -> usize {
        let spans = self.0.borrow();
        let first = spans.partition_point(|(span, _)| span.end <= line.start);
        if let Some((span, "keyword")) = spans.get(first)
            && span.start >= line.start
            && span.end <= line.end
            && source.get(span.clone()).is_some_and(syntax::control)
        {
            return line.start;
        }
        0
    }

    pub fn silent(&self, at: usize) -> bool {
        let spans = self.0.borrow();
        let i = spans.partition_point(|(span, _)| span.end <= at);
        spans.get(i).is_some_and(|(span, kind)| {
            span.contains(&at) && matches!(*kind, "comment" | "string" | "number")
        })
    }
}

pub fn attach(state: &mut EditorState) -> Hints {
    let hints = Hints::default();
    let shared = hints.clone();
    state.ensure_highlighter_factory(Rc::new(move |_| Some(Box::new(Litrity(shared.clone(), 0)))));
    hints
}

struct Litrity(Hints, usize);

impl Litrity {
    fn colorize(&mut self, edit: Option<InputEdit>, text: &Rope) {
        let previous = std::mem::replace(&mut self.1, text.len());
        let mut spans = self.0.0.borrow_mut();
        if text.len() > LIMIT {
            *spans = Vec::new();
            return;
        }
        // For a few lines held in one chunk, lexing in place costs less
        // than looking up the previous statement through Rope line indexes.
        if text.len() <= 256
            && let Some(source) = text.as_str()
        {
            Self::rescan(&mut spans, source);
            return;
        }
        // A semicolon at the end of a complete statement resets both
        // contextual highlighting and identifier lookahead. Reuse the
        // untouched prefix only when this boundary is provably outside a
        // comment/string. Full rescans remain bounded by LIMIT.
        if let Some(edit) = edit
            && previous <= LIMIT
            && previous + edit.new_end_byte == text.len() + edit.old_end_byte
            && edit.start_byte <= text.len()
            && text.is_char_boundary(edit.start_byte)
        {
            // Edits leave the prefix through start_byte intact. GPUI has
            // already located the first affected line for us.
            let row = edit.start_position.row;
            for prior in (row.saturating_sub(8)..row).rev() {
                let line = text.slice_line(prior);
                let skipped = line
                    .chars_at(line.len())
                    .reversed()
                    .take(64)
                    .take_while(|c| c.is_ascii_whitespace())
                    .count();
                if skipped == line.len()
                    || !line.is_char_boundary(line.len() - skipped - 1)
                    || line.char(line.len() - skipped - 1) != ';'
                {
                    continue;
                }
                // slice_line excludes LF and the whitespace count includes CR.
                let end = text.line_start_offset(prior) + line.len();
                let at = end - skipped - 1;
                let first = spans.partition_point(|(span, _)| span.end <= at);
                if spans.get(first).is_some_and(|(span, _)| span.start <= at) {
                    continue;
                }
                spans.truncate(first);
                let start = end + 1;
                let source: Cow<'_, str> = text.slice(start..).into();
                syntax::scan_into(&source, start, &mut spans);
                return;
            }
        }
        let source: Cow<'_, str> = text.slice(..).into();
        Self::rescan(&mut spans, &source);
    }

    fn rescan(spans: &mut Vec<syntax::Span>, source: &str) {
        spans.clear();
        syntax::scan_into(source, 0, spans);
        // A large paste followed by a clear should not pin its allocation.
        if spans.capacity() > 4096 && spans.capacity() > spans.len() * 4 {
            spans.shrink_to_fit();
        }
    }
}

impl InputHighlighter for Litrity {
    fn language(&self) -> SharedString {
        "Litrity".into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.colorize(edit, text);
    }

    fn styles(
        &self,
        visible: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut output = Vec::new();
        let mut cursor = visible.start;
        let spans = self.0.0.borrow();
        let first = spans.partition_point(|(span, _)| span.end <= cursor);
        for (span, kind) in &spans[first..] {
            if span.start >= visible.end {
                break;
            }
            if span.start > cursor {
                output.push((cursor..span.start, HighlightStyle::default()));
            }
            let end = span.end.min(visible.end);
            let annotation = matches!(*kind, "attribute" | "attribute.delimiter");
            let mut style = resolver
                .style(if annotation { "attribute" } else { kind })
                .unwrap_or_default();
            if annotation {
                // Keep a second visual cue when hues are hard to tell apart.
                style.font_weight = Some(gpui_kit::FontWeight::SEMIBOLD);
            }
            output.push((span.start.max(cursor)..end, style));
            cursor = end;
        }
        if cursor < visible.end {
            output.push((cursor..visible.end, HighlightStyle::default()));
        }
        output
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn distinguish_control_and_annotation_in_both_themes() {
        let luminance = |c: gpui_kit::Hsla| {
            let rgb = c.to_rgb();
            let channel = |n: f32| {
                if n <= 0.04045 {
                    n / 12.92
                } else {
                    ((n + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
        };
        for dark in [false, true] {
            let (kw, tag) = super::control_colors(dark);
            assert_ne!(kw, tag);
            let bg = luminance(gpui_kit::rgb(if dark { 0x202731 } else { 0xf1f4f7 }).into());
            for c in [kw, tag] {
                let ink = luminance(c);
                assert!((ink.max(bg) + 0.05) / (ink.min(bg) + 0.05) >= 4.5);
            }
        }
    }

    #[test]
    fn control_start_respects_multiline_lexical_context() {
        use super::{Hints, syntax};
        let hints = Hints::default();
        for (before, line, direct) in [
            ("// 준비", "  if:ready (ok)", true),
            ("while:search (ok)", "\tif:ready", true),
            ("/* 한글", "  if:ready (ok)", false),
            ("r#\"📚", "  if:ready (ok)", false),
            ("if:ready (", "    not ok)", false),
            ("if:ready (", "    ready())", false),
        ] {
            let source = format!("{before}\n{line}");
            let start = before.len() + 1;
            *hints.0.borrow_mut() = syntax::scan(&source);
            assert_eq!(
                hints.control_start(&source, start..source.len()),
                if direct { start } else { 0 }
            );
        }
    }

    #[test]
    fn incremental_styles_match_whole_document_scans() {
        use super::{Hints, InputEdit, Litrity, Rope, RopeExt, syntax};
        let parts = [
            "",
            " ",
            "a",
            "한글",
            "📚",
            "fn main()",
            "/*",
            "*/",
            "// x;\n",
            "if: name",
            "r#\"a;\n",
            "\"#",
            "\n",
            ";\n",
            "end",
            " (",
            ";\n\n",
            ";  \r\n",
            " // 한글;\r\n",
        ];
        let mut seed = 17usize;
        let mut index = |n| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 9) % n
        };
        // Exercise both single-chunk and incremental scans, including
        // boundaries with CRLF, non-ASCII text and a split Rope.
        let mut source = "// 한글\r\n".repeat(150)
            + "fn foo()\n    local n:i32 = 3;\n    /* multi;\n */ return n;\nfoo end\n";
        let mut highlighter = Litrity(Hints::default(), 0);
        highlighter.colorize(None, &Rope::from(source.as_str()));
        for pass in 0..800 {
            if pass == 400 {
                source = String::from("local n:i32 = 3;\r\nreturn n;\r\n");
                highlighter.colorize(None, &Rope::from(source.as_str()));
            }
            let old = Rope::from(source.as_str());
            let limits = source
                .char_indices()
                .map(|(i, _)| i)
                .chain([source.len()])
                .collect::<Vec<_>>();
            let a = index(limits.len());
            let b = a + index((limits.len() - a).min(6));
            let part = parts[index(parts.len())];
            let start = limits[a];
            source.replace_range(start..limits[b], part);
            let text = Rope::from(source.as_str());
            let change = InputEdit {
                start_byte: start,
                old_end_byte: limits[b],
                new_end_byte: start + part.len(),
                start_position: old.offset_to_point(start),
                old_end_position: old.offset_to_point(limits[b]),
                new_end_position: text.offset_to_point(start + part.len()),
            };
            highlighter.colorize(Some(change), &text);
            assert_eq!(
                *highlighter.0.0.borrow(),
                syntax::scan(&source),
                "{source:?}"
            );
        }
    }
}
