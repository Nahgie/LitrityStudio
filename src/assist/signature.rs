//! Reuse the displayed call signature while the caret moves between arguments.
//! The selected compiler supplies authoritative overloads and parameter ranges.
use super::{MAX_FILE, Query};
use crate::{Studio, highlight::Hints};
use gpui_kit::{Context, Focusable, Task, Window, component::input::Rope};
use serde_json::Value;
use std::{ops::Range, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Site {
    tab: usize,
    open: usize,
    argument: usize,
}

fn before_space(text: &Rope, mut end: usize) -> usize {
    for ch in text.chars_at(end).reversed().take(256) {
        if !ch.is_whitespace() {
            break;
        }
        end -= ch.len_utf8();
    }
    end
}

// Only look for a type list immediately before '('. A bare comparison
// inside the argument list must never swallow a separator. Ignore map
// arrows and bracketed array bounds when matching nested types.
fn call_name_end(text: &Rope, open: usize, hints: &Hints) -> usize {
    let end = before_space(text, open);
    if text.chars_at(end).reversed().next() != Some('>') {
        return end;
    }
    let mut pos = end;
    let (mut angles, mut brackets) = (0usize, 0usize);
    for ch in text.chars_at(end).reversed().take(1024) {
        pos -= ch.len_utf8();
        if !matches!(
            ch,
            '<' | '>' | '[' | ']' | '(' | ')' | ';' | '=' | '{' | '}'
        ) || hints.silent(pos)
        {
            continue;
        }
        match ch {
            ']' => brackets += 1,
            '[' if brackets > 0 => brackets -= 1,
            _ if brackets > 0 => {}
            '>' if text.chars_at(pos).reversed().next() == Some('-') => {}
            '>' => angles += 1,
            '<' if angles == 1 => return before_space(text, pos),
            '<' if angles > 1 => angles -= 1,
            _ => break,
        }
    }
    end
}

fn site(tab: usize, text: &Rope, at: usize, hints: &Hints) -> Option<Site> {
    let (mut depth, mut argument, mut pos) = (0usize, 0usize, at);
    let mut skip_to = at;
    // Restrict work to the immediate call; comments and strings reuse editor
    // highlighting. Only delimiters require a span lookup.
    for ch in text.chars_at(at).reversed().take(4096) {
        pos -= ch.len_utf8();
        if pos >= skip_to
            || !matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';')
            || hints.silent(pos)
        {
            continue;
        }
        match ch {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth > 0 => {
                depth -= 1;
                if ch == '(' && depth == 0 {
                    skip_to = call_name_end(text, pos, hints);
                }
            }
            '(' => {
                let end = call_name_end(text, pos, hints);
                skip_to = end;
                let mut start = end;
                for c in text.chars_at(end).reversed().take(256) {
                    if !(c.is_ascii_alphanumeric() || c == '_') {
                        break;
                    }
                    start -= 1;
                }
                if start != end {
                    let call = text.slice(start..end);
                    let reserved = call.len() <= 8
                        && ["if", "for", "foreach", "while", "switch", "ref", "return"]
                            .iter()
                            .any(|name| call.len() == name.len() && call.chars().eq(name.chars()));
                    if !reserved {
                        return Some(Site {
                            tab,
                            open: pos,
                            argument,
                        });
                    }
                }
                argument = 0;
            }
            ',' if depth == 0 => argument += 1,
            '[' | '{' if depth == 0 => argument = 0,
            ';' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Guide {
    site: Option<Site>,
    cursor: usize,
    request: Option<Task<()>>,
    answered: bool,
    manual: bool,
    pub(crate) help: Option<Help>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Help {
    pub(crate) choices: Vec<Signature>,
    pub(crate) selected: usize,
    pub(crate) resolved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signature {
    pub(crate) label: String,
    pub(crate) highlight: Option<Range<usize>>,
}

fn byte_at(label: &str, offset: u64) -> Option<usize> {
    let mut units = 0;
    for (i, c) in label.char_indices() {
        if units == offset {
            return Some(i);
        }
        units += c.len_utf16() as u64;
        if units > offset {
            return None;
        }
    }
    (units == offset).then_some(label.len())
}

fn parameter(label: &str, info: &Value) -> Option<Range<usize>> {
    if let Some(name) = info.as_str() {
        let start = label.find(name)?;
        return (!name.is_empty()).then_some(start..start + name.len());
    }
    let [from, to] = info.as_array()?.as_slice() else {
        return None;
    };
    let r = byte_at(label, from.as_u64()?)?..byte_at(label, to.as_u64()?)?;
    (!r.is_empty()).then_some(r)
}

impl Signature {
    // Move the highlight on a local preview immediately, even if the user
    // moves back into an earlier argument without editing any text.
    pub(super) fn preview(label: String, active: usize) -> Self {
        let mut item = Self {
            label,
            highlight: None,
        };
        item.retarget(active);
        item
    }

    fn retarget(&mut self, index: usize) {
        self.highlight = None;
        let Some(open) = self.label.find('(') else {
            return;
        };
        let mut start = open + 1;
        let mut current = 0;
        let mut depth = 0usize;
        for (at, c) in self.label.char_indices().skip_while(|(i, _)| *i <= open) {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' if self.label[..at].ends_with('-') => {}
                '>' | ')' | ']' if depth > 0 => depth -= 1,
                ',' | ')' if depth == 0 => {
                    if current == index {
                        let trimmed = self.label[start..at].trim_start();
                        if !trimmed.is_empty() {
                            self.highlight = Some(at - trimmed.len()..at);
                        }
                        return;
                    }
                    if c == ')' {
                        return;
                    }
                    current += 1;
                    start = at + 1;
                }
                _ => {}
            }
        }
    }
}

impl Guide {
    // Cursor observers and edit notifications can describe the same caret.
    // The edit path invalidates both flags before checking a changed buffer.
    fn current_at(&self, tab: usize, cursor: usize) -> bool {
        self.cursor == cursor
            && self.site.is_some_and(|site| site.tab == tab)
            && (self.answered || self.request.is_some())
    }

    pub(super) fn next(&mut self) {
        if let Some(help) = self.help.as_mut()
            && help.choices.len() > 1
        {
            help.next();
            self.manual = true;
        }
    }

    fn answer(&mut self, mut answer: Option<Help>) -> bool {
        // A preview is not a selection. Keep only an explicit choice and
        // match by signature, as the compiler may reorder filtered overloads.
        let pinned = self
            .help
            .as_ref()
            .filter(|_| self.manual)
            .and_then(|h| h.choices.get(h.selected));
        self.manual = false;
        if let (Some(old), Some(new)) = (pinned, &mut answer)
            && let Some(index) = new.choices.iter().position(|sig| sig.label == old.label)
        {
            new.resolved &= new.selected == index;
            new.selected = index;
            self.manual = true;
        }
        self.answered = true;
        if self.help == answer {
            return false;
        }
        self.help = answer;
        true
    }

    fn reuse_for(&mut self, point: Site) -> Option<Help> {
        let prior = self.site?;
        if prior.tab != point.tab || prior.open != point.open {
            return None;
        }
        let mut help = self.help.take()?;
        if prior.argument != point.argument {
            for signature in &mut help.choices {
                signature.retarget(point.argument);
            }
        }
        Some(help)
    }

    pub(super) fn preview(&mut self, tab: usize, arg: usize, help: Help) -> bool {
        if self.answered
            || self.help.is_some()
            || !self
                .site
                .is_some_and(|point| point.tab == tab && point.argument == arg)
        {
            return false;
        }
        self.help = Some(help);
        true
    }
}

impl Help {
    fn parse(response: Value) -> Option<Self> {
        let active = response["activeParameter"].as_u64().unwrap_or(0);
        let signatures = response["signatures"].as_array()?;
        let index_of = |key: &str| {
            response[key]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .filter(|&i| i < signatures.len())
        };
        let exact = index_of("activeSignature");
        // While typing, Core may rank a partial match without resolving
        // overload ambiguity. Keep its weaker visual treatment.
        let preferred = exact.or_else(|| index_of("litrityPreferredSignature"));
        let mut choices = Vec::new();
        let mut selected = None;
        // Keep the compiler's preferred overload even in very large sets.
        let extra = preferred.filter(|&i| i >= 32);
        for i in (0..signatures.len().min(32 - usize::from(extra.is_some()))).chain(extra) {
            let sig = &signatures[i];
            let Some(label) = sig["label"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 2048 && !v.chars().any(char::is_control))
            else {
                continue;
            };
            let index = sig["activeParameter"].as_u64().unwrap_or(active) as usize;
            let highlight = parameter(label, &sig["parameters"][index]["label"]);
            if Some(i) == preferred {
                selected = Some(choices.len());
            }
            choices.push(Signature {
                label: label.to_owned(),
                highlight,
            });
        }
        (!choices.is_empty()).then_some(Self {
            resolved: signatures.len() == 1 || exact.is_some() && selected.is_some(),
            selected: selected.unwrap_or_default(),
            choices,
        })
    }

    fn next(&mut self) {
        self.selected = (self.selected + 1) % self.choices.len();
        self.resolved = false;
    }
}

impl Studio {
    pub(crate) fn signature_at_caret(
        &mut self,
        explicit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.current else { return };
        let tab = &self.tabs[index];
        let editor = tab.editor.read(cx);
        if self.settings.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
            || !self.prefs.assistance
            || editor.is_composing()
            || !editor.selected_range().is_empty()
            || !tab.editor.focus_handle(cx).is_focused(w)
            || tab.tracked.is_none()
            || editor.text().len() > MAX_FILE
        {
            self.assist.guide = Guide::default();
            return;
        }
        let cursor = editor.cursor();
        if !explicit && self.assist.guide.current_at(index, cursor) {
            return;
        }
        let Some(point) = site(index, editor.text(), cursor, &tab.hints) else {
            if self.assist.guide.site.is_some() {
                if self.assist.guide.help.is_some() {
                    cx.notify();
                }
                self.assist.guide = Guide::default();
            }
            return;
        };
        if self.assist.guide.site == Some(point) {
            self.assist.guide.cursor = cursor;
            if explicit && self.assist.guide.help.is_some() {
                self.assist.guide.next();
                cx.notify();
                return;
            }
            if !explicit && (self.assist.guide.request.is_some() || self.assist.guide.answered) {
                return;
            }
        }
        let refreshing = self.assist.guide.site == Some(point) && self.assist.guide.help.is_some();
        let task = cx.spawn_in(w, async move |weak, cx| {
            // One request after movement settles, including the first keystrokes
            // after an opening parenthesis. Dropping the task cancels its reply.
            if !explicit {
                cx.background_executor()
                    .timer(Duration::from_millis(if refreshing { 55 } else { 18 }))
                    .await;
            }
            let Some((generation, rx)) = weak
                .update_in(cx, |s, w, cx| {
                    if s.current != Some(point.tab) || s.assist.guide.site != Some(point) {
                        return None;
                    }
                    let tab = &s.tabs[point.tab];
                    let path = tab.doc.path.clone();
                    let offset = tab.editor.read(cx).cursor();
                    let uri = tab.tracked.as_ref()?.uri.clone();
                    let (reply, rx) = async_channel::bounded(1);
                    let generation = s.analysis_request(
                        &path,
                        Query {
                            method: "textDocument/signatureHelp",
                            uri,
                            offset,
                            keywords: false,
                            reply,
                        },
                        w,
                        cx,
                    )?;
                    Some((generation, rx))
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let result = rx.recv().await;
            let _ = weak.update_in(cx, |s, w, cx| {
                if s.current != Some(point.tab)
                    || s.assist.guide.site != Some(point)
                    || s.assist.generation != generation
                    || !s.tabs[point.tab].editor.focus_handle(cx).is_focused(w)
                    || s.settings.is_some()
                {
                    return;
                }
                if let Ok(response) = result
                    && s.assist.guide.answer(Help::parse(response))
                {
                    cx.notify();
                }
            });
        });
        let retargeted = !refreshing && self.assist.guide.help.is_some();
        let help = self.assist.guide.reuse_for(point);
        self.assist.guide = Guide {
            site: Some(point),
            cursor,
            request: Some(task),
            manual: help.is_some() && self.assist.guide.manual,
            help,
            answered: false,
        };
        if retargeted {
            cx.notify();
        }
    }

    pub(crate) fn on_signature_move(
        &mut self,
        source: &gpui_kit::Entity<gpui_kit::component::input::EditorState>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assist.guide.site.is_some()
            && self.current.is_some_and(|i| &self.tabs[i].editor == source)
        {
            self.signature_at_caret(false, w, cx);
        }
    }

    pub(super) fn signature_after_edit(
        &mut self,
        index: usize,
        event: &gpui_kit::component::input::InputEditsEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [(edit, text)] = event.edits() else {
            self.assist.guide = Guide::default();
            return;
        };
        // Paired parentheses, an accepted completion, or a pasted generic
        // call may be one edit. Follow the delimiter preceding the caret.
        let tab = &self.tabs[index];
        let cursor = tab.editor.read(cx).cursor();
        let trigger = cursor > edit.start_byte
            && cursor <= edit.new_end_byte
            && cursor <= text.len()
            // All triggers are ASCII, so a UTF-8 continuation byte never matches.
            && match text.byte(cursor - 1) {
                b'(' | b',' => true,
                b')' => self.assist.guide.site.is_some(),
                _ => false,
            }
            && !tab.hints.silent(cursor - 1);
        if let Some(point) = self.assist.guide.site {
            if point.tab != index || edit.start_byte <= point.open {
                self.assist.guide = Guide::default();
            } else {
                // The same argument can change the selected overload or
                // inferred type. Retain the card while the new query settles.
                self.assist.guide.answered = false;
                self.assist.guide.request = None;
            }
        }
        if trigger || self.assist.guide.site.is_some() {
            self.signature_at_caret(false, w, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn skip_repeat_caret_scans_and_identical_authoritative_cards() {
        let mut guide = Guide {
            site: Some(Site {
                tab: 1,
                open: 12,
                argument: 0,
            }),
            cursor: 19,
            ..Default::default()
        };
        let help = Help::parse(json!({"signatures":[{"label":"fn read(v: string)"}]}));
        assert!(!guide.current_at(1, 19));
        assert!(guide.answer(help.clone()));
        assert!(guide.current_at(1, 19));
        assert!(!guide.current_at(2, 19));
        assert!(!guide.current_at(1, 20));
        assert!(!guide.answer(help));
        guide.answered = false;
        assert!(!guide.current_at(1, 19));
        assert!(guide.answer(None));
        assert!(!guide.answer(None));
    }

    #[test]
    fn map_utf16_parameters_and_multiple_overloads() {
        let label = "fn 읽기(💫: i32, 책: string)";
        let a = label.find('책').unwrap();
        let offset = label[..a].encode_utf16().count();
        let mut help = Help::parse(
            json!({"activeParameter":1,"activeSignature":1,"signatures":[
                {"label":"fn f(n: i32)"},
                {"label":label,"parameters":[{},{"label":[offset,offset+1]}]}
            ]}),
        )
        .unwrap();
        assert_eq!(help.selected, 1);
        assert_eq!(help.choices[1].highlight, Some(a..a + "책".len()));
        assert_eq!(parameter("a💫z", &json!([2, 3])), None);
        assert_eq!(parameter("abc", &json!([1, 4])), None);
        assert_eq!(parameter("abc", &json!("b")), Some(1..2));
        help.next();
        assert_eq!(help.selected, 0);
        assert!(Help::parse(Value::Null).is_none());
    }

    #[test]
    fn compiler_selection_beats_preview_but_respects_explicit_browsing() {
        let point = Site {
            tab: 2,
            open: 17,
            argument: 0,
        };
        let strings = "fn pick(v: string) -> string";
        let numbers = "fn pick(v: i32) -> i32";
        let answer = |first: &str, second: &str, active| {
            Help::parse(json!({
                "activeSignature":active, "signatures":[{"label":first},{"label":second}]
            }))
            .unwrap()
        };
        let mut guide = Guide {
            site: Some(point),
            ..Default::default()
        };
        assert!(guide.preview(2, 0, answer(strings, numbers, 0)));
        guide.answer(Some(answer(strings, numbers, 1)));
        let selected = guide.help.as_ref().unwrap();
        assert!(selected.resolved);
        assert_eq!(selected.choices[selected.selected].label, numbers);
        assert!(!guide.preview(2, 0, answer(strings, numbers, 0)));
        guide.next();
        guide.answer(Some(answer(numbers, strings, 0)));
        let selected = guide.help.as_ref().unwrap();
        assert_eq!(selected.choices[selected.selected].label, strings);
        assert!(!selected.resolved);
        guide.answer(Some(answer(numbers, "fn pick()", 0)));
        assert_eq!(guide.help.as_ref().unwrap().selected, 0);
        assert!(!guide.manual);
        guide.answer(None);
        assert!(guide.help.is_none());
    }

    #[test]
    fn recovered_preference_is_weaker_than_a_resolution_or_explicit_choice() {
        let mut response = json!({
            "litrityPreferredSignature": 1,
            "signatures":[{"label":"fn f(x: string)"},{"label":"fn f(x: i32)"}]
        });
        let mut guide = Guide::default();
        guide.answer(Help::parse(response.clone()));
        let help = guide.help.as_ref().unwrap();
        assert_eq!(help.selected, 1);
        assert!(!help.resolved);
        guide.next();
        guide.answer(Help::parse(response.clone()));
        assert_eq!(guide.help.as_ref().unwrap().selected, 0);
        response["activeSignature"] = json!(0);
        let exact = Help::parse(response).unwrap();
        assert_eq!(exact.selected, 0);
        assert!(exact.resolved);
    }

    #[test]
    fn ambiguous_signatures_are_previews_and_late_active_overloads_survive_the_cap() {
        let mut response = json!({"signatures":(0..48)
            .map(|n| json!({"label":format!("fn pick<Type{n}>()")}))
            .collect::<Vec<_>>()});
        let help = Help::parse(response.clone()).unwrap();
        assert!(!help.resolved);
        response["activeSignature"] = json!(39);
        let help = Help::parse(response).unwrap();
        assert!(help.resolved);
        assert_eq!(help.choices.len(), 32);
        assert_eq!(help.choices[help.selected].label, "fn pick<Type39>()");
    }

    #[test]
    fn same_call_reuses_overload_selection_and_retargets_locally() {
        let point = Site {
            tab: 2,
            open: 17,
            argument: 1,
        };
        let label = "fn search(a: Pair<i32,string>,  b: string, c: 책) -> i32";
        let mut signature = Signature::preview(label.into(), 1);
        assert_eq!(&label[signature.highlight.take().unwrap()], "b: string");
        let mut guide = Guide {
            site: Some(point),
            help: Some(Help {
                choices: vec![signature.clone(), signature],
                selected: 1,
                resolved: false,
            }),
            ..Default::default()
        };
        assert!(guide.reuse_for(Site { open: 18, ..point }).is_none());
        assert!(guide.reuse_for(Site { tab: 3, ..point }).is_none());
        let help = guide
            .reuse_for(Site {
                argument: 0,
                ..point
            })
            .unwrap();
        assert_eq!(help.selected, 1);
        assert!(
            help.choices
                .iter()
                .all(|s| &s.label[s.highlight.clone().unwrap()] == "a: Pair<i32,string>")
        );
    }

    #[test]
    fn count_only_outer_argument_delimiters() {
        for (s, expected) in [
            ("f(", Some(0)),
            ("f(a,\ng(1,2),arr[3,4], ", Some(3)),
            ("f(g(1,", Some(1)),
            ("module.pick<i32>(", Some(0)),
            ("f(module.pick<map string -> i32, Pair<X,Y>>(arg, ", Some(1)),
            (
                "f(module.pick<map string -> i32, Pair<X,Y>>(arg), ",
                Some(1),
            ),
            ("f(g<i32[2], Pair<i32, string>>(1), 2, ", Some(2)),
            ("f(a < b, c > d, ", Some(2)),
            ("f(한글, ", Some(1)),
            ("f(a,b)", None),
            ("f(a; ", None),
        ] {
            assert_eq!(
                site(0, &Rope::from(s), s.len(), &Hints::default()).map(|v| v.argument),
                expected
            );
        }
    }
}
