// Litrity Studio additions to gpui-base 1.0.0. See LITRITY-CHANGES.md.
use super::*;

/// Nothing enters the rope or the undo log until there is actual text.
/// The byte anchor is an empty physical line. Visual columns are display only.
#[derive(Default)]
pub(super) struct DeferredIndent {
    pub(super) enabled: bool,
    pub(super) pending: Option<(usize, String)>,
    pub(super) composing: Option<(usize, String)>,
}

impl<M: InputModeKind> InputBaseState<M> {
    pub fn virtual_indentation(mut self, enabled: bool) -> Self {
        self.indent_hint.enabled = enabled;
        self
    }

    pub fn set_virtual_indent(&mut self, indent: String, cx: &mut Context<Self>) {
        let at = self.cursor();
        if !self.indent_hint.enabled
            || !self.is_code_editor()
            || !self.selections.is_single()
            || !self.active_selection().is_empty()
            || self.ime_marked_range.is_some()
            || !indent.bytes().all(|b| matches!(b, b' ' | b'\t'))
            || self
                .text
                .line_start_offset(self.text.offset_to_point(at).row)
                != at
            || !matches!(self.text.char_at(at), None | Some('\n' | '\r'))
        {
            return;
        }
        self.indent_hint.pending = Some((at, indent));
        cx.notify();
    }

    pub(super) fn virtual_whitespace(&self) -> Option<&str> {
        let (at, indent) = self.indent_hint.pending.as_ref()?;
        (self.selections.is_single()
            && self.active_selection().is_empty()
            && self.ime_marked_range.is_none()
            && self.cursor() == *at)
            .then_some(indent.as_str())
    }

    pub fn virtual_indent_columns(&self) -> usize {
        let Some(indent) = self.virtual_whitespace() else {
            return 0;
        };
        let step = self.mode.tab_size().tab_size.max(1);
        indent.bytes().fold(0, |col, b| {
            col + if b == b'\t' { step - col % step } else { 1 }
        })
    }

    pub(crate) fn reset_virtual_indent(&mut self) {
        self.indent_hint.pending = None;
    }

    pub(crate) fn adjust_virtual_indent(
        &mut self,
        deeper: bool,
        single: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.virtual_whitespace().is_none() || !self.is_editable() {
            return false;
        }
        let col = self.virtual_indent_columns();
        if !deeper && col == 0 {
            return false;
        }
        let tab = self.mode.tab_size();
        let step = tab.tab_size.max(1);
        let next = if deeper {
            col + step - col % step
        } else if single {
            col - 1
        } else {
            (col - 1) / step * step
        };
        let prefix = if tab.hard_tabs {
            "\t".repeat(next / step) + &" ".repeat(next % step)
        } else {
            " ".repeat(next)
        };
        self.set_virtual_indent(prefix, cx);
        true
    }

    // Preserve a real split line's indentation. Only defer whitespace which
    // would be the entire new line, never trim user-entered document text.
    pub(super) fn should_defer_indent(&self, end: usize) -> bool {
        self.indent_hint.enabled
            && self.is_code_editor()
            && matches!(self.text.char_at(end), None | Some('\r' | '\n'))
    }

    // The IME must see exactly its own marked string, excluding the indent.
    // Commit retains the prefix. Cancellation removes it in the same input
    // transaction, including platforms that cancel with an empty commit.
    pub(super) fn indent_input<'a>(
        &mut self,
        range: &mut Range<usize>,
        value: &'a str,
        marking: bool,
    ) -> (Cow<'a, str>, usize, Option<String>) {
        if !self.indent_hint.enabled || self.replaying_history {
            return (Cow::Borrowed(value), 0, None);
        }
        if let Some(mark) = self.ime_marked_range {
            if (!marking || value.is_empty())
                && let Some((at, prefix)) = self.indent_hint.composing.take()
                && value.is_empty()
                && mark.start == at + prefix.len()
                && *range == (mark.start..mark.end)
                && self.text.slice(at..mark.start).chars().eq(prefix.chars())
            {
                range.start = at;
                return (Cow::Borrowed(value), 0, Some(prefix));
            }
        } else if range.start == range.end
            && !value.is_empty()
            && !value.starts_with(['\r', '\n'])
            && self.virtual_whitespace().is_some()
            && let Some((at, indent)) = self.indent_hint.pending.take()
            && at == range.start
            && !indent.is_empty()
        {
            let n = indent.len();
            let combined = format!("{indent}{value}");
            if marking {
                self.indent_hint.composing = Some((at, indent));
            }
            return (Cow::Owned(combined), n, None);
        }
        (Cow::Borrowed(value), 0, None)
    }

    /// Percent opacity of spaces and tabs. None retains the current theme.
    pub fn whitespace_opacity(&self) -> Option<(u8, u8)> {
        self.indicator_opacity
    }

    pub fn set_whitespace_opacity(&mut self, space: u8, tab: u8, cx: &mut Context<Self>) {
        self.indicator_opacity = Some((space.min(100), tab.min(100)));
        cx.notify();
    }
}
