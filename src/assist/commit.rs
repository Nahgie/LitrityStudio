//! One source of truth for the visible choice, navigation and insertion.
//! No deferred edits or text copied out of a previously painted frame.
use super::{Assist, EditorState, RopeExt, Studio};
use gpui_kit::{App, Context, Entity, Focusable, KeyDownEvent, Window};
use lsp_types::{CompletionItem, CompletionItemKind as Kind, CompletionTextEdit};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Picker {
    selected: Option<String>,
    first: usize,
}

impl Picker {
    pub(super) fn retain(&mut self, items: &[CompletionItem]) -> bool {
        if self.selected.is_some() && self.index(items).is_some() {
            return true;
        }
        *self = Self::default();
        false
    }

    fn index(&self, items: &[CompletionItem]) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        items.iter().position(|item| &item.label == selected)
    }
}

impl Assist {
    pub(crate) fn visible_choices(
        &self,
        items: &[CompletionItem],
        rows: usize,
    ) -> (usize, Range<usize>) {
        let selected = self.picker.index(items).unwrap_or(0);
        let first = self
            .picker
            .first
            .min(items.len().saturating_sub(rows))
            .min(selected)
            .max((selected + 1).saturating_sub(rows));
        (selected, first..(first + rows).min(items.len()))
    }

    pub(crate) fn tab_accepts(&self, e: &EditorState) -> bool {
        let m = e.completion_items();
        !(self.soft
            && m.query.is_empty()
            && (self.fields.is_some()
                || m.trigger_start_offset
                    .is_some_and(|at| whitespace_before(e, at).is_some())))
    }
    pub(crate) fn soft_choice(&self) -> bool {
        self.soft
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Accept {
    Tab,
    Enter,
    Click { revision: u64, index: usize },
    Plain { revision: u64, index: usize },
    Character(char),
}

pub(crate) fn callable(item: &CompletionItem) -> bool {
    matches!(item.kind, Some(Kind::FUNCTION | Kind::METHOD))
}

fn no_parameters(item: &CompletionItem) -> bool {
    item.detail.as_deref().is_some_and(|d| {
        !d.is_empty()
            && d.lines().all(|line| {
                line.split_once('(')
                    .is_some_and(|(_, args)| args.trim_start().starts_with(')'))
            })
    })
}

pub(crate) fn completion_example(item: &CompletionItem) -> &'static str {
    if item.kind != Some(Kind::KEYWORD) {
        return "";
    }
    match item.label.as_str() {
        "entry" => "entry fn main() → i32",
        "if" => "if (…)   …   if end",
        "while" => "while (…)   …   while end",
        "for" => "for (…; …; …)   …   for end",
        "foreach" => "foreach (… in …)   …   foreach end",
        "switch" => "switch (…)   …   switch end",
        "return" => "return …;",
        "local" => "local …: … = …;",
        "const" => "const …: … = …;",
        "fn" => "fn …(…) → …",
        "class" => "class …   …   end",
        "enum" => "enum … → i32   …   end",
        "interface" => "interface …   …   end",
        "generator" => "generator fn …(…) → …",
        "async" => "async fn …(…) → …",
        "spawn" => "spawn …(…)",
        "await" => "await …",
        "include" => "include …;",
        _ => "",
    }
}

// Punctuation can commit a deliberately selected row, or an unambiguous
// prefix in the appropriate context. A fuzzy hit never changes plain typing.
fn accepts_char(c: char, item: &CompletionItem, query: &str, pinned: bool, single: bool) -> bool {
    if !pinned && (query.is_empty() || !single || !item.label.starts_with(query)) {
        return false;
    }
    match c {
        '(' => callable(item),
        '.' => matches!(
            item.kind,
            Some(Kind::MODULE | Kind::VARIABLE | Kind::FIELD | Kind::CLASS | Kind::ENUM)
        ),
        ':' => item.kind == Some(Kind::KEYWORD) && crate::syntax::control(&item.label),
        ' ' => item.kind == Some(Kind::KEYWORD) && (pinned || query.len() >= 2),
        ',' | ';' => pinned && !callable(item) && item.kind != Some(Kind::KEYWORD),
        _ => false,
    }
}

struct Insertion {
    value: String,
    caret: usize,
    follow: bool,
}

fn insertion(
    item: &CompletionItem,
    how: Accept,
    next: Option<char>,
    line_indent: Option<&str>,
    unit: &str,
    existing_close: bool,
) -> Insertion {
    let label = item.label.as_str();
    let mut value = label.to_owned();
    let mut caret = None;
    let mut follow = false;
    let expand = matches!(how, Accept::Tab | Accept::Click { .. });
    let boundary =
        next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | ',' | ';' | '}'));
    if let Accept::Character(ch) = how
        && ch != '('
    {
        if Some(ch) != next {
            value.push(ch);
        }
        follow = matches!(ch, ' ' | '.' | ',');
    } else if callable(item) && (boundary || how == Accept::Character('(')) && next != Some('(') {
        value.push_str("()");
        if !no_parameters(item) || how == Accept::Character('(') {
            caret = Some(value.len() - 1);
            follow = true;
        }
    } else if expand && item.kind == Some(Kind::KEYWORD) && boundary {
        if let Some(indent) = line_indent
            && matches!(next, None | Some('\n'))
            && crate::syntax::control(label)
        {
            value.push_str(" ()");
            caret = Some(value.len() - 1);
            follow = true;
            if !existing_close {
                value.push_str(&format!("\n\n{indent}{label} end"));
            }
        } else if label == "entry" && line_indent == Some("") && matches!(next, None | Some('\n')) {
            value = format!("entry fn main() -> i32\n{unit}return 0;\nmain end");
            caret = value.find("0;");
        } else if !next.is_some_and(|c| matches!(c, ' ' | '\t'))
            && matches!(
                label,
                "local"
                    | "return"
                    | "fn"
                    | "entry"
                    | "const"
                    | "global"
                    | "include"
                    | "class"
                    | "async"
                    | "await"
                    | "spawn"
                    | "yield"
            )
        {
            value.push(' ');
            follow = matches!(
                label,
                "return" | "entry" | "async" | "await" | "spawn" | "yield"
            );
        }
    }
    Insertion {
        caret: caret.unwrap_or(value.len()),
        value,
        follow,
    }
}

fn whitespace_before(editor: &EditorState, at: usize) -> Option<String> {
    let text = editor.text();
    let start = text.line_start_offset(text.offset_to_point(at).row);
    if at - start > 512 {
        return None;
    }
    let segment = text.slice(start..at);
    segment
        .chars()
        .all(|c| matches!(c, ' ' | '\t'))
        .then(|| segment.to_string())
}

impl Studio {
    pub(crate) fn choice_editor(&self, w: &Window, cx: &App) -> Option<Entity<EditorState>> {
        let tab = self.tabs.get(self.current?)?;
        let e = tab.editor.read(cx);
        let menu = e.completion_items();
        if !menu.open
            || menu.items.is_empty()
            || self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
            || !self.prefs.assistance
            || !tab.editor.focus_handle(cx).is_focused(w)
            || !e.is_editable()
            || e.is_composing()
            || !e.selected_range().is_empty()
            || e.selections().len() != 1
            || menu.trigger_start_offset?.checked_add(menu.query.len())? != e.cursor()
        {
            return None;
        }
        Some(tab.editor.clone())
    }

    pub(crate) fn move_choice(
        &mut self,
        delta: isize,
        rows: usize,
        wrap: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.choice_editor(w, cx) else {
            return;
        };
        let items = &editor.read(cx).completion_items().items;
        let (ix, range) = self.assist.visible_choices(items, rows);
        let n = items.len();
        let next = if wrap {
            (ix as isize + delta).rem_euclid(n as isize) as usize
        } else {
            ix.saturating_add_signed(delta).min(n - 1)
        };
        self.assist.picker.selected = Some(items[next].label.clone());
        self.assist.picker.first = range.start.min(next).max((next + 1).saturating_sub(rows));
        self.pin_completion();
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn choice_character(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.is_ime_in_progress()
            || key.modifiers.control
            || key.modifiers.platform
            || key.modifiers.alt
            || event.is_held
        {
            return;
        }
        let Some(ch) = key
            .key_char
            .as_deref()
            .filter(|s| s.len() == 1)
            .and_then(|c| c.chars().next())
        else {
            return;
        };
        if self.field_separator(ch, w, cx)
            || (matches!(ch, '(' | '.' | ':' | ' ' | ',' | ';')
                && self.commit_suggestion(Accept::Character(ch), w, cx))
        {
            w.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(crate) fn commit_suggestion(
        &mut self,
        how: Accept,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.choice_editor(w, cx) else {
            return false;
        };
        let state = editor.read(cx);
        let menu = state.completion_items();
        let selected = match how {
            Accept::Enter if self.assist.soft => return false,
            Accept::Plain { revision, index } | Accept::Click { revision, index }
                if revision == menu.revision() && index < menu.items.len() =>
            {
                index
            }
            Accept::Click { .. } | Accept::Plain { .. } => return false,
            _ => self.assist.picker.index(&menu.items).unwrap_or(0),
        };
        let item = &menu.items[selected];
        let Some(CompletionTextEdit::Edit(edit)) = item.text_edit.as_ref() else {
            return false;
        };
        let text = state.text();
        let start = text.position_to_offset(&edit.range.start);
        let end = text.position_to_offset(&edit.range.end);
        if Some(start) != menu.trigger_start_offset
            || end < state.cursor()
            || !text
                .slice(start..state.cursor())
                .chars()
                .eq(menu.query.chars())
        {
            return false;
        }
        if let Accept::Character(ch) = how {
            if self.assist.soft
                || end != state.cursor()
                || text.char_at(end) == Some(ch)
                || !accepts_char(
                    ch,
                    item,
                    &menu.query,
                    self.assist.picker.selected.is_some(),
                    menu.items.len() == 1
                        || (!menu.query.is_empty()
                            && item.label.starts_with(&menu.query)
                            && menu
                                .items
                                .iter()
                                .filter(|i| i.label.starts_with(&menu.query))
                                .take(2)
                                .count()
                                == 1),
                )
            {
                return false;
            }
        }
        let mut indent = whitespace_before(state, start);
        if how == Accept::Tab && !self.assist.tab_accepts(state) {
            self.leave_soft_menu(w, cx);
            self.assist.recent = None;
            return false;
        }
        let unit = if self.prefs.tabs {
            "\t".to_owned()
        } else {
            " ".repeat(self.prefs.width)
        };
        if let Some(prefix) = indent.as_mut()
            && state.virtual_indent_columns() > 0
        {
            *prefix = if self.prefs.tabs {
                unit.repeat(state.virtual_indent_columns() / self.prefs.width.max(1))
            } else {
                " ".repeat(state.virtual_indent_columns())
            };
        }
        let next = text.char_at(end);
        let plain = matches!(how, Accept::Plain { .. });
        let expand =
            matches!(how, Accept::Tab | Accept::Click { .. }) && self.assist.expands(item, state);
        let existing = expand
            && crate::syntax::control(&item.label)
            && indent
                .as_ref()
                .is_some_and(|ws| crate::blocks::closing_ahead(text, end, &item.label, ws));
        let template = if expand && !existing {
            let line = text.line_start_offset(text.offset_to_point(start).row);
            let prefix = text.slice(line..start).to_string();
            let ws = indent
                .as_deref()
                .unwrap_or_else(|| &prefix[..prefix.len() - prefix.trim_start().len()]);
            super::snippets::Expansion::new(&item.label, &prefix, ws, &unit)
        } else {
            None
        };
        let mut fields = None;
        let edit = if let Some(template) = template {
            let caret = template.fields.caret();
            let follow = matches!(item.label.as_str(), "if" | "while" | "switch" | "return");
            fields = Some(template.fields);
            Insertion {
                value: template.value,
                caret,
                follow,
            }
        } else if plain {
            Insertion {
                value: item.label.clone(),
                caret: item.label.len(),
                follow: false,
            }
        } else if self.assist.context == super::provider::IMPORT
            && matches!(next, None | Some('\n'))
        {
            let value = format!("{};", item.label);
            Insertion {
                caret: value.len(),
                value,
                follow: false,
            }
        } else {
            insertion(item, how, next, indent.as_deref(), &unit, existing)
        };
        let skip = !plain && callable(item) && next == Some('(');
        let at = edit.caret + usize::from(skip);
        let value = edit.value;
        let follow = edit.follow || skip;
        let changed = !text.slice(start..end).chars().eq(value.chars());
        self.assist
            .history
            .remember(self.assist.context, &menu.query, &item.label);
        self.assist.recent = None;
        self.assist.picker = Picker::default();
        self.assist.trigger = None;
        self.assist.automatic = None;
        self.pin_completion();
        let ok = editor.update(cx, |e, cx| {
            e.dismiss_completion_overlay(cx);
            if !changed {
                e.set_selected_range(start + at..start + at, cx);
                return true;
            }
            if !e.apply_completion_edit(start..end, &value, at, w, cx) {
                return false;
            }
            if let Some(session) = &mut fields {
                let offset = e.cursor() - at;
                session.begin(offset, offset + value.len());
                session.select(e, cx);
            }
            true
        });
        if ok && fields.is_some() {
            self.assist.fields = fields;
        }
        if ok && follow {
            if changed {
                self.assist.follow = Some(editor.read(cx).cursor());
            } else {
                self.signature_at_caret(false, w, cx);
                self.offer_completions(true, w, cx);
            }
        }
        cx.notify();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::{Accept, CompletionItem, Kind, insertion};

    #[test]
    fn mixed_arity_overloads_leave_the_caret_inside_the_call() {
        let mut item = CompletionItem {
            label: "read".into(),
            kind: Some(Kind::FUNCTION),
            detail: Some("fn read() -> i32".into()),
            ..Default::default()
        };
        let plain = insertion(&item, Accept::Tab, None, None, "    ", false);
        assert_eq!(plain.caret, "read()".len());
        item.detail
            .as_mut()
            .unwrap()
            .push_str("\nfn read(v: i32) -> i32");
        let overloaded = insertion(&item, Accept::Tab, None, None, "    ", false);
        assert_eq!(overloaded.value, "read()");
        assert_eq!(overloaded.caret, "read(".len());
        assert!(overloaded.follow);
    }
}
