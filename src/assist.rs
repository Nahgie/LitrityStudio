//! Share immutable editor text with a worker. No compiler wait, file I/O
//! or full-buffer encoding takes place on the keystroke path.
mod commit;
mod modules;
mod snippets;
pub(crate) use commit::{Accept, callable, completion_example};
pub(crate) use ranking::completion_match_ranges;
mod process;
mod provider;
mod ranking;
mod signature;
mod wire;
mod worker;

use crate::{Studio, Tab, core_tools::Fault, language};
use gpui_kit::{
    App, Context, Focusable, Task, WeakEntity, Window,
    component::input::{EditorState, InputEditsEvent, RopeExt},
};
use lsp_types::{Diagnostic, DiagnosticSeverity, Range};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use wire::Delta;
use worker::{Event, Handle, MAX_ISSUES, Overlay, Query, Snapshot};

const MAX_DOCS: usize = 32;
const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_TOTAL: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Assist {
    generation: u64,
    refresh: u64,
    revision: i32,
    worker: Option<Handle>,
    incoming: Option<Task<()>>,
    scheduled: Option<Task<()>>,
    automatic: Option<Task<()>>,
    prediction: Option<Task<()>>,
    soft: bool,
    picker: commit::Picker,
    pub(crate) tools_open: bool,
    fields: Option<snippets::Fields>,
    shapes: snippets::Shapes,
    context: u8,
    history: provider::History,
    follow: Option<usize>,
    guide: signature::Guide,
    recent: Option<provider::Recent>,
    trigger: Option<(Instant, usize, usize)>,
    due: Option<Instant>,
    current: Option<Arc<Snapshot>>,
    pub status: Option<Result<String, Fault>>,
    pub panel: bool,
    pub checking: bool,
    pub issues: BTreeMap<PathBuf, Vec<Diagnostic>>,
}

pub(super) struct Tracked {
    uri: String,
    version: i32,
    delta: Option<Delta>,
}

pub(super) fn install(
    editor: &mut EditorState,
    studio: WeakEntity<Studio>,
    path: &Path,
    enabled: bool,
) {
    editor.set_custom_completion_view(enabled);
    if enabled {
        provider::install(editor, studio, path);
    }
}

impl Assist {
    pub(crate) fn help(&self) -> Option<&signature::Help> {
        self.guide.help.as_ref()
    }
    pub(crate) fn close_signature(&mut self) {
        self.guide = Default::default();
    }

    pub(crate) fn next_overload(&mut self) {
        self.guide.next();
    }

    fn next(&mut self) -> i32 {
        self.revision = self.revision.checked_add(1).unwrap_or(1);
        self.revision
    }

    pub fn track(&mut self, path: &Path) -> Option<Tracked> {
        if language(path) != "Litrity" {
            return None;
        }
        Some(Tracked {
            uri: wire::file_uri(path)?,
            version: self.next(),
            delta: None,
        })
    }

    pub fn counts(&self) -> (usize, usize) {
        let mut counts = (0, 0);
        for issue in self.issues.values().flatten() {
            if issue.severity == Some(DiagnosticSeverity::ERROR) {
                counts.0 += 1;
            } else {
                counts.1 += 1;
            }
        }
        counts
    }
}

fn decorate(tab: &Tab, items: &[Diagnostic], cx: &mut App) {
    for editor in std::iter::once(&tab.editor).chain(tab.original.as_ref().map(|(e, _)| e)) {
        editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&text);
                for issue in items {
                    let Some(range) = wire::display_range(&text, issue.range) else {
                        continue;
                    };
                    let mut issue = issue.clone();
                    issue.range = range;
                    set.push(issue);
                }
            }
            editor.clear_diagnostic_popover(cx);
            cx.notify();
        });
    }
}

impl Studio {
    fn clear_issues(&mut self, cx: &mut Context<Self>) {
        if self.assist.issues.is_empty() {
            return;
        }
        for tab in &self.tabs {
            if self.assist.issues.contains_key(&tab.doc.path) {
                decorate(tab, &[], cx);
            }
        }
        self.assist.issues.clear();
        cx.notify();
    }

    pub(super) fn restart_analysis(&mut self, cx: &mut Context<Self>) {
        self.clear_issues(cx);
        let generation = self.assist.generation;
        let panel = self.assist.panel;
        let revision = self.assist.revision;
        self.assist = Assist {
            generation,
            revision,
            panel,
            ..Default::default()
        };
        self.schedule_analysis(true, cx);
        cx.notify();
    }

    pub(super) fn record_edit(
        &mut self,
        index: usize,
        edges: crate::changes::Edges,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs.assistance {
            return;
        }
        let Some(track) = self.tabs[index].tracked.as_mut() else {
            return;
        };
        track
            .delta
            .get_or_insert(Delta {
                base: track.version,
                edges,
            })
            .edges
            .combine(edges);
        track.version = self.assist.next();
        self.assist.tools_open = false;
        if self.current == Some(index)
            && let Some(fields) = self.assist.fields.as_mut()
            && !fields.update(event)
        {
            self.assist.fields = None;
            cx.notify();
        }
        let recent = self.assist.recent.take();
        let follow = self.assist.follow.take();
        let picker = std::mem::take(&mut self.assist.picker);
        let editor = &self.tabs[index].editor;
        if editor.read(cx).completion_items().open {
            editor.update(cx, |e, cx| e.dismiss_completion_overlay(cx));
        }
        self.schedule_analysis(false, cx);
        if self.current == Some(index) {
            self.signature_after_edit(index, event, window, cx);
        }
        let [(edit, text)] = event.edits() else {
            return;
        };
        if self.current != Some(index)
            || self.settings.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        let tab = &self.tabs[index];
        if follow.is_some_and(|at| at == tab.editor.read(cx).cursor()) {
            self.signature_at_caret(false, window, cx);
            self.offer_completions(true, window, cx);
            return;
        }
        if let Some(mut recent) = recent
            && tab.editor.focus_handle(cx).is_focused(window)
            && !tab.hints.silent(edit.new_end_byte.saturating_sub(1))
            && let Some(refinement) = tab.editor.update(cx, |editor, cx| {
                recent.refine(
                    index,
                    edit,
                    &self.assist.history,
                    self.assist.context,
                    editor,
                    cx,
                )
            })
        {
            self.assist.picker = picker;
            let studio = cx.weak_entity();
            self.assist.prediction = tab.editor.update(cx, |e, cx| {
                let menu = e.completion_items();
                if self.assist.picker.retain(&menu.items) {
                    self.assist.soft = false;
                    return None;
                }
                self.assist.soft = menu.query.is_empty()
                    || menu
                        .items
                        .first()
                        .is_some_and(|item| item.label == menu.query);
                recent.refresh(refinement, e, studio, &tab.doc.path, window, cx)
            });
            self.assist.recent = Some(recent);
            return;
        }
        if text.len() > MAX_FILE || !tab.editor.focus_handle(cx).is_focused(window) {
            return;
        }
        let state = tab.editor.read(cx);
        let cursor = state.cursor();
        let inserted = edit.new_end_byte.saturating_sub(edit.start_byte);
        // A miss or an exact match can close the menu. Backspacing must
        // restore the suggestions even when the old cache is gone.
        let backspace =
            inserted == 0 && cursor == edit.start_byte && edit.old_end_byte == cursor + 1;
        if state.is_composing()
            || cursor == 0
            || !backspace && cursor <= edit.start_byte
            || inserted > 96
            || cursor > edit.new_end_byte
            || !text.is_char_boundary(cursor)
            || tab.hints.silent(cursor - 1)
        {
            return;
        }
        let mut preceding = text.chars_at(cursor).reversed();
        let Some(trigger) = preceding.next() else {
            return;
        };
        let identifier = provider::identifier(trigger);
        // A single key on a virtually indented line arrives with the entire
        // indentation prefix in the same edit. It is still the first letter.
        let first = identifier
            && cursor == edit.new_end_byte
            && (backspace
                || inserted == 1
                || text
                    .slice(edit.start_byte..cursor - 1)
                    .chars()
                    .all(|c| matches!(c, ' ' | '\t')));
        if backspace && !identifier && !matches!(trigger, '.' | ':' | '(' | ',' | '=') {
            return;
        }
        if !(first
            || matches!(
                trigger,
                '.' | ':'
                    | '='
                    | '('
                    | '['
                    | ','
                    | '>'
                    | ' '
                    | '\n'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | '%'
                    | '<'
                    | '&'
                    | '|'
                    | '^'
                    | '!'
                    | '?'
                    | '~'
            ))
        {
            return;
        }
        // Prediction already schedules its own task. Only queue a timer for
        // edits inside a word, where a burst can share a single request.
        let continuing = identifier && preceding.next().is_some_and(provider::identifier);
        if !continuing {
            self.offer_completions(true, window, cx);
            return;
        }
        let delay = Duration::from_millis(4);
        self.assist.trigger = Some((Instant::now() + delay, index, cursor));
        if self.assist.automatic.is_some() {
            return;
        }
        self.assist.automatic = Some(cx.spawn_in(window, async move |weak, cx| {
            let mut delay = delay;
            loop {
                cx.background_executor().timer(delay).await;
                let result = weak.update_in(cx, |this, w, cx| {
                    let Some((due, tab, offset)) = this.assist.trigger else {
                        this.assist.automatic = None;
                        return None;
                    };
                    if let Some(next) = due.checked_duration_since(Instant::now()) {
                        return Some(next);
                    }
                    this.assist.automatic = None;
                    this.assist.trigger = None;
                    if this.current == Some(tab)
                        && this.tabs[tab].editor.read(cx).cursor() == offset
                    {
                        this.offer_completions(true, w, cx);
                    }
                    None
                });
                let Ok(Some(next)) = result else {
                    break;
                };
                delay = next;
            }
        }));
    }

    pub(super) fn pin_completion(&mut self) {
        self.assist.prediction = None;
        self.assist.soft = false;
    }

    pub(super) fn leave_soft_menu(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self.assist.soft
            && let Some(tab) = self.current.and_then(|i| self.tabs.get(i))
            && tab.editor.focus_handle(cx).is_focused(w)
            && !tab.editor.read(cx).is_composing()
        {
            tab.editor
                .update(cx, |e, cx| e.dismiss_completion_overlay(cx));
            self.pin_completion();
        }
    }

    pub(crate) fn close_choices(&mut self, w: &Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.current.and_then(|i| self.tabs.get(i))
            && tab.editor.focus_handle(cx).is_focused(w)
        {
            tab.editor
                .update(cx, |e, cx| e.dismiss_completion_overlay(cx));
        }
        self.assist.tools_open = false;
        self.assist.picker = Default::default();
        self.assist.follow = None;
        self.assist.trigger = None;
        self.assist.automatic = None;
        self.assist.recent = None;
        self.pin_completion();
        cx.notify();
    }

    pub(super) fn dismiss_assistance(&mut self) {
        self.assist.tools_open = false;
        self.assist.fields = None;
        self.assist.picker = Default::default();
        self.assist.follow = None;
        self.pin_completion();
        self.assist.guide = Default::default();
        self.assist.trigger = None;
        self.assist.automatic = None;
        self.assist.recent = None;
    }

    pub(super) fn offer_completions(&mut self, auto: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.prefs.assistance
            || self.settings.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return;
        };
        if tab.tracked.is_none() || !tab.editor.focus_handle(cx).is_focused(w) {
            return;
        }
        self.assist.trigger = None;
        self.assist.automatic = None;
        self.assist.recent = None;
        let weak = cx.weak_entity();
        self.assist.shapes = Default::default();
        self.assist.context = 0;
        self.assist.picker = Default::default();
        self.assist.soft = false;
        self.assist.prediction = tab.editor.update(cx, |editor, cx| {
            if editor.is_composing() || !editor.is_editable() || editor.text().len() > MAX_FILE {
                return None;
            }
            provider::offer(editor, weak, &tab.doc.path, tab.hints.clone(), auto, w, cx)
        });
    }
    pub(super) fn composition_ended(&mut self, cx: &mut Context<Self>) {
        // Unmarking can commit without another edit event. Resume a deferred
        // check once instead of polling GPUI during a long IME composition.
        if self.assist.checking && self.assist.scheduled.is_none() && self.assist.current.is_none()
        {
            self.schedule_analysis(false, cx);
        }
    }

    pub(super) fn schedule_analysis(&mut self, refresh: bool, cx: &mut Context<Self>) {
        self.pin_completion();
        self.assist.generation += 1;
        self.assist.recent = None;
        self.assist.trigger = None;
        self.assist.current = None;
        if refresh {
            self.assist.refresh += 1;
        }
        self.clear_issues(cx);
        if !self.prefs.assistance || !self.tabs.iter().any(|t| t.tracked.is_some()) {
            self.assist.scheduled = None;
            self.assist.incoming = None;
            self.assist.worker = None;
            self.assist.guide = Default::default();
            self.assist.automatic = None;
            self.assist.status = None;
            self.assist.panel = false;
            self.assist.checking = false;
            return;
        }
        self.assist.checking = true;
        self.assist.due =
            Some(Instant::now() + Duration::from_millis(if refresh { 40 } else { 210 }));
        if self.assist.scheduled.is_some() {
            return;
        }
        self.assist.scheduled = Some(cx.spawn(async move |weak, cx| {
            loop {
                let delay = weak.update(cx, |this, cx| {
                    let due = this.assist.due?;
                    if let Some(delay) = due.checked_duration_since(Instant::now()) {
                        return Some(delay);
                    }
                    this.assist.scheduled = None;
                    this.sync_analysis(None, cx);
                    None
                });
                let Ok(Some(delay)) = delay else {
                    break;
                };
                cx.background_executor().timer(delay).await;
            }
        }));
    }

    fn analysis_snapshot(&mut self, cx: &App) -> Result<Option<Arc<Snapshot>>, Fault> {
        if let Some(s) = &self.assist.current {
            return Ok(Some(s.clone()));
        }
        let mut docs = Vec::new();
        let mut total = 0;
        for tab in &self.tabs {
            let Some(track) = &tab.tracked else {
                continue;
            };
            let editor = tab.editor.read(cx);
            if editor.is_composing() {
                return Ok(None);
            }
            let text = editor.text();
            total += text.len();
            if docs.len() >= MAX_DOCS || total > MAX_TOTAL || text.len() > MAX_FILE {
                return Err(Fault::Limit);
            }
            docs.push(Overlay {
                uri: track.uri.clone(),
                text: text.clone(),
                version: track.version,
                delta: track.delta,
            });
        }
        if docs.is_empty() {
            return Ok(None);
        }
        Ok(Some(Arc::new(Snapshot {
            generation: self.assist.generation,
            refresh: self.assist.refresh,
            docs,
        })))
    }

    fn submit_analysis(
        &mut self,
        query: Option<Query>,
        cx: &mut Context<Self>,
    ) -> Result<Option<u64>, Fault> {
        if !self.prefs.assistance {
            return Ok(None);
        }
        let Some(snapshot) = self.analysis_snapshot(cx)? else {
            return Ok(None);
        };
        if self.assist.worker.is_none() {
            let (worker, events) = Handle::start(
                self.app_dir.clone(),
                self.prefs.core.clone(),
                self.root.clone(),
            )?;
            self.assist.worker = Some(worker);
            self.assist.incoming = Some(cx.spawn(async move |weak, cx| {
                while let Ok(event) = events.recv().await {
                    if weak
                        .update(cx, |this, cx| this.analysis_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        if !self
            .assist
            .worker
            .as_ref()
            .is_some_and(|w| w.sync(snapshot.clone(), query))
        {
            return Err(Fault::Disconnected);
        }
        if self.assist.current.is_none() {
            for tab in &mut self.tabs {
                if let Some(track) = &mut tab.tracked {
                    track.delta = None;
                }
            }
            self.assist.current = Some(snapshot);
        }
        self.assist.scheduled = None;
        self.assist.due = None;
        Ok(Some(self.assist.generation))
    }

    fn sync_analysis(&mut self, query: Option<Query>, cx: &mut Context<Self>) -> Option<u64> {
        match self.submit_analysis(query, cx) {
            Ok(v) => v,
            Err(error) => {
                self.assist.worker = None;
                self.assist.incoming = None;
                self.assist.checking = false;
                self.assist.status = Some(Err(error));
                self.clear_issues(cx);
                cx.notify();
                None
            }
        }
    }

    fn analysis_request(
        &mut self,
        path: &Path,
        query: Query,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let tab = &self.tabs[self.current?];
        let editor = tab.editor.read(cx);
        if tab.doc.path != path
            || editor.is_composing()
            || !tab.editor.focus_handle(cx).is_focused(w)
            || self.settings.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
            || !self.prefs.assistance
            || tab.tracked.is_none()
            || (query.method == "textDocument/hover"
                && (tab.hints.silent(query.offset) || editor.completion_items().open))
            || (matches!(
                query.method,
                "textDocument/completion" | "textDocument/signatureHelp"
            ) && editor.cursor() != query.offset)
        {
            return None;
        }
        self.sync_analysis(Some(query), cx)
    }

    fn analysis_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(status) => {
                if status.is_err() {
                    self.assist.checking = false;
                }
                if self.assist.status != Some(status.clone()) {
                    self.assist.recent = None;
                    self.clear_issues(cx);
                    self.assist.status = Some(status);
                    cx.notify();
                }
            }
            Event::Issues {
                generation,
                path,
                mut diagnostics,
            } => {
                if generation != self.assist.generation {
                    return;
                }
                if self.assist.checking {
                    self.assist.checking = false;
                    if self.assist.panel {
                        cx.notify();
                    }
                }
                let old = self.assist.issues.remove(&path);
                let used: usize = self.assist.issues.values().map(Vec::len).sum();
                diagnostics.truncate(MAX_ISSUES.saturating_sub(used));
                diagnostics.sort_by_key(|d| d.range.start);
                if old.is_none() && diagnostics.is_empty() {
                    return;
                }
                if let Some(tab) = self.tabs.iter().find(|t| t.doc.path == path) {
                    if tab.tracked.is_none() && tab.dirty {
                        return;
                    }
                    decorate(tab, &diagnostics, cx);
                }
                if !diagnostics.is_empty() {
                    self.assist.issues.insert(path, diagnostics);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn jump(
        &mut self,
        path: &Path,
        range: Range,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() || self.confirming || !path.starts_with(&self.root) {
            return;
        }
        self.open(path, w, cx);
        let Some(tab) = self
            .current
            .and_then(|i| self.tabs.get(i))
            .filter(|t| t.doc.path == path)
        else {
            return;
        };
        tab.editor.update(cx, |editor, cx| {
            let Some(selection) = wire::display_range(editor.text(), range) else {
                return;
            };
            let start = editor.text().position_to_offset(&selection.start);
            let end = editor.text().position_to_offset(&selection.end);
            editor.set_cursor_position(selection.start, w, cx);
            editor.set_selected_range_with_direction(start..end, true, cx);
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn next_problem(
        &mut self,
        _: &crate::NextProblem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.current.and_then(|i| self.tabs.get(i)).and_then(|t| {
            let ed = t.editor.read(cx);
            Some((&t.doc.path, wire::position(ed.text(), ed.cursor())?))
        });
        let mut destinations = self
            .assist
            .issues
            .iter()
            .flat_map(|(path, list)| list.iter().map(move |d| (path, d.range)));
        let target = destinations
            .clone()
            .find(|(path, range)| current.is_none_or(|now| (*path, range.start) > now))
            .or_else(|| destinations.next())
            .map(|(path, range)| (path.clone(), range));
        if let Some((path, range)) = target {
            self.jump(&path, range, w, cx);
        }
    }

    pub(super) fn configure_analysis(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if tab.tracked.is_none() {
                continue;
            }
            for editor in
                std::iter::once(&tab.editor).chain(tab.original.as_ref().map(|(state, _)| state))
            {
                let studio = cx.weak_entity();
                editor.update(cx, |editor, cx| {
                    editor.dismiss_lsp_overlays(cx);
                    let state = editor.lsp_mut();
                    state.completion_provider = None;
                    state.definition_provider = None;
                    state.hover_provider = None;
                    state.show_document = None;
                    install(editor, studio, &tab.doc.path, self.prefs.assistance);
                });
            }
        }
        self.restart_analysis(cx);
    }
}
