use super::*;
use crate::debugger::{Inspection, attach};
use gpui_kit::component::input::InputState;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(crate) enum Edit {
    Condition(PathBuf, usize),
    Watch(Option<usize>),
}

pub(crate) struct Prompt {
    pub edit: Edit,
    pub input: Entity<InputState>,
    _events: Subscription,
}

#[derive(Default)]
pub(crate) struct Inspector {
    pub watches: Vec<String>,
    pub watch_mode: bool,
    pub expanded: BTreeSet<String>,
    pub results: BTreeMap<String, Inspection>,
    pub task: usize,
    pub stopped: usize,
    pub threads: Vec<(usize, usize)>,
    pub threads_limited: bool,
    pub selecting: Option<usize>,
    pub limited: bool,
    pub prompt: Option<Prompt>,
    pub targets: Option<Vec<attach::Process>>,
    pub pid: Option<u32>,
    next: usize,
    pending: BTreeMap<usize, (String, usize)>,
}

impl Inspector {
    pub(super) fn reset_frame(&mut self) {
        self.pending.clear();
        self.results.clear();
        self.task = 0;
        self.stopped = 0;
        self.selecting = None;
        self.threads.clear();
        self.threads_limited = false;
        self.limited = false;
    }

    pub fn loading(&self, expr: &str) -> bool {
        self.pending.values().any(|(key, _)| key == expr)
    }

    pub(super) fn accept(&mut self, mut page: Inspection) {
        // A late reply from the previous stack/frame must not replace the
        // current value, even when the expression has the same spelling.
        let Some((key, offset)) = self.pending.remove(&page.request) else {
            return;
        };
        if offset > 0 && page.value.is_ok() {
            if let Some(first) = self.results.get_mut(&key)
                && first.children.len() == offset
            {
                first.children.append(&mut page.children);
                first.limited = page.limited;
            }
        } else {
            self.results.insert(key, page);
        }
    }
}

impl Studio {
    pub(crate) fn expression_error(&self, code: &str) -> String {
        let key = match code {
            "name" => "expr_name",
            "type" => "expr_type",
            "field" => "expr_field",
            "index" => "expr_index",
            "zero" => "expr_zero",
            "overflow" => "expr_overflow",
            "bool" => "expr_bool",
            "limit" => "expr_limit",
            "frame" | "snapshot" => "expr_snapshot",
            _ => "expr_syntax",
        };
        self.tr(key)
    }

    pub(crate) fn inspect(&mut self, key: String, offset: usize, cx: &mut Context<Self>) {
        if !self.debug.paused() || self.debug.inspector.loading(&key) {
            return;
        }
        let state = &mut self.debug.inspector;
        let Some(client) = self.debug.client.as_ref() else {
            return;
        };
        state.next = state.next.wrapping_add(1);
        let id = state.next;
        if let Err(err) = client.evaluate(id, state.task, self.debug.selected, offset, &key) {
            return self.fail(err, cx);
        }
        state.pending.insert(id, (key, offset));
        cx.notify();
    }

    pub(super) fn refresh_values(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.debug.inspector;
        state.pending.clear();
        state.results.clear();
        let keys = state
            .watches
            .iter()
            .chain(&state.expanded)
            .cloned()
            .collect::<BTreeSet<_>>();
        for key in keys {
            self.inspect(key, 0, cx);
        }
    }

    pub(crate) fn toggle_value(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.debug.inspector.expanded.remove(&key) {
            self.debug.inspector.expanded.insert(key.clone());
            if !self.debug.inspector.results.contains_key(&key) {
                self.inspect(key, 0, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn select_task(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.debug.paused()
            && self.debug.inspector.task != id
            && let Some(client) = &self.debug.client
        {
            if let Err(err) = client.select(id) {
                return self.fail(err, cx);
            }
            self.debug.inspector.selecting = Some(id);
            cx.notify();
        }
    }

    pub(crate) fn edit_condition(
        &mut self,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return;
        };
        if language(&tab.doc.path) != "Litrity" {
            return self.fail(self.tr("breakpoint_source"), cx);
        }
        let line = line.unwrap_or_else(|| tab.editor.read(cx).cursor_position().line as usize + 1);
        self.edit_expression(Edit::Condition(tab.doc.path.clone(), line), window, cx);
    }

    pub(crate) fn edit_expression(
        &mut self,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming {
            return;
        }
        let text = match &edit {
            Edit::Condition(file, line) => {
                if self.debug.active() && !self.debug.paused() {
                    return self.fail(self.tr("breakpoint_pause"), cx);
                }
                self.debug
                    .markers
                    .borrow()
                    .points
                    .get(&(file.clone(), *line))
                    .cloned()
                    .unwrap_or_default()
            }
            Edit::Watch(index) => index
                .and_then(|i| self.debug.inspector.watches.get(i))
                .cloned()
                .unwrap_or_default(),
        };
        self.debug.points_open = false;
        self.debug.inspector.targets = None;
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let events = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !input.read(cx).is_composing() {
                this.apply_expression(w, cx);
            }
        });
        input.focus_handle(cx).focus(window, cx);
        self.debug.inspector.prompt = Some(Prompt {
            edit,
            input,
            _events: events,
        });
        self.error = None;
        cx.notify();
    }

    pub(crate) fn close_expression(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.debug.inspector.prompt = None;
        self.reveal_pending_frame(window, cx);
        if let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) {
            tab.editor.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn apply_expression(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &self.debug.inspector.prompt else {
            return;
        };
        if prompt.input.read(cx).is_composing() {
            return;
        }
        let text = prompt.input.read(cx).value().trim().to_string();
        if !text.is_empty() && !debugger::valid_expression(&text) {
            return self.fail(self.tr("expr_limit"), cx);
        }
        match prompt.edit.clone() {
            Edit::Condition(file, line) => {
                self.debug
                    .markers
                    .borrow_mut()
                    .points
                    .insert((file, line), text);
                for tab in &self.tabs {
                    tab.editor.update(cx, |_, cx| cx.notify());
                }
            }
            Edit::Watch(index) => {
                let state = &mut self.debug.inspector;
                if let Some(i) = index.filter(|i| *i < state.watches.len()) {
                    state.expanded.remove(&state.watches[i]);
                    state.watches.remove(i);
                }
                if !text.is_empty() && !state.watches.contains(&text) {
                    let pos = index
                        .unwrap_or(state.watches.len())
                        .min(state.watches.len());
                    state.watches.insert(pos, text);
                }
                state.watch_mode = true;
                self.debug.panel = true;
                self.refresh_values(cx);
            }
        }
        self.error = None;
        self.close_expression(window, cx);
    }

    pub(crate) fn remove_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        let state = &mut self.debug.inspector;
        if index < state.watches.len() {
            let key = state.watches.remove(index);
            state.expanded.remove(&key);
            state.results.remove(&key);
        }
        cx.notify();
    }

    pub(crate) fn process_menu(&mut self, cx: &mut Context<Self>) {
        if self.debug.active() {
            return;
        }
        match attach::discover(&self.app_dir, &self.root) {
            Ok(targets) => self.debug.inspector.targets = Some(targets),
            Err(e) => return self.fail(e, cx),
        }
        self.debug.points_open = false;
        self.language_menu = false;
        cx.notify();
    }
}
