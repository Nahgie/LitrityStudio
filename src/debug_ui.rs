mod build;
mod console;
mod inspect;
use build::BuildPane;
pub(crate) use inspect::{Edit, Inspector};

use super::*;
use crate::debugger::attach;
use crate::debugger::{self, Action, Client, Event, Frame, Job, Points, Target};
use gpui_kit::component::input::{InputHitArea, LineDecoration, LineDecorationProvider, Position};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

#[derive(Default)]
struct Markers {
    points: Points,
    selected: Option<(PathBuf, usize)>,
}

struct Decorations {
    path: PathBuf,
    markers: Rc<RefCell<Markers>>,
}

impl LineDecorationProvider for Decorations {
    fn has_gutter_icons(&self) -> bool {
        true
    }

    fn line_decorations(&self, rows: Range<usize>, _: &App) -> Vec<LineDecoration> {
        let markers = self.markers.borrow();
        let selected = markers
            .selected
            .as_ref()
            .filter(|(path, line)| *path == self.path && rows.contains(&(line - 1)))
            .map(|(_, line)| *line);
        let mut items = Vec::new();
        let range = (self.path.clone(), rows.start + 1)..(self.path.clone(), rows.end + 1);
        for ((_, line), condition) in markers.points.range(range) {
            if selected != Some(*line) {
                items.push(
                    LineDecoration::new(line - 1)
                        .with_background(rgba(0xe65a6519).into())
                        .with_gutter_icon(
                            "icons/circle-dot.svg",
                            rgb(if condition.is_empty() {
                                0xee5966
                            } else {
                                0xc581e6
                            })
                            .into(),
                        ),
                );
            }
        }
        if let Some(line) = selected {
            let at_break = markers.points.contains_key(&(self.path.clone(), line));
            let color = rgb(if at_break { 0xee5966 } else { 0xd69729 });
            items.push(
                LineDecoration::new(line - 1)
                    .with_background(rgba(0xe9ac3439).into())
                    .with_gutter_icon("icons/arrow-right.svg", color.into()),
            );
        }
        items
    }
}

#[derive(Default)]
pub(super) struct DebugState {
    pub target: Target,
    pub profile: project::Profile,
    pub attached_mode: Option<project::Selection>,
    pub inspector: Inspector,
    pub client: Option<Client>,
    receiver: Option<Task<()>>,
    resume_pending: bool,
    reveal_pending: bool,
    pub frames: Vec<Frame>,
    pub selected: usize,
    pub panel: bool,
    pub points_open: bool,
    pub output: Vec<u8>,
    pub console: console::Console,
    pub build: BuildPane,
    pub status: &'static str,
    pub exit_code: Option<i32>,
    pub truncated: bool,
    markers: Rc<RefCell<Markers>>,
    // Only files with unsaved line moves need a snapshot. Dropping their
    // edits must not move breakpoints in the unchanged file on disk.
    saved_rows: BTreeMap<PathBuf, Vec<(usize, String)>>,
}

impl DebugState {
    pub fn reset(&mut self) {
        *self = Self {
            target: self.target,
            ..Self::default()
        };
    }

    pub fn active(&self) -> bool {
        self.client.is_some()
    }

    pub fn debugging(&self) -> bool {
        self.active() && self.build.job == Job::Debug
    }

    pub fn paused(&self) -> bool {
        self.active() && !self.resume_pending && !self.frames.is_empty()
    }

    pub fn count(&self) -> usize {
        self.markers.borrow().points.len()
    }

    pub fn points(&self) -> Points {
        self.markers.borrow().points.clone()
    }

    pub fn move_breakpoints(&mut self, path: &Path, change: &InputEditsEvent) -> bool {
        let mut markers = self.markers.borrow_mut();
        if markers.points.is_empty() {
            return false;
        }
        let mut moved = false;
        for (edit, _) in change.edits() {
            let start = edit.start_position;
            let old = edit.old_end_position.row;
            let new = edit.new_end_position.row;
            if old != new {
                if !self.saved_rows.contains_key(path) {
                    let range = (path.to_owned(), 1)..=(path.to_owned(), usize::MAX);
                    let lines = markers
                        .points
                        .range(range)
                        .map(|((_, line), condition)| (*line, condition.clone()))
                        .collect();
                    self.saved_rows.insert(path.to_owned(), lines);
                }
                moved |= shift_lines(&mut markers.points, path, start.row, start.column, old, new);
            }
        }
        moved
    }

    pub fn finish_edits(&mut self, path: &Path, restore: bool) {
        if let Some(rows) = self.saved_rows.remove(path)
            && restore
        {
            let mut markers = self.markers.borrow_mut();
            markers.points.retain(|(file, _), _| file.as_path() != path);
            markers.points.extend(
                rows.into_iter()
                    .map(|(n, value)| ((path.to_owned(), n), value)),
            );
        }
    }

    pub fn marks(&self, path: PathBuf) -> Rc<dyn LineDecorationProvider> {
        Rc::new(Decorations {
            path,
            markers: self.markers.clone(),
        })
    }
}

// Editor events use zero-based positions, the wire protocol uses one-based
// lines. Inserting at column zero moves the previous line's first character.
fn shift_lines(
    points: &mut Points,
    path: &Path,
    row: usize,
    column: usize,
    old: usize,
    new: usize,
) -> bool {
    let start = row + 1 + usize::from(column > 0);
    let range = (path.to_owned(), start)..=(path.to_owned(), usize::MAX);
    let affected: Vec<_> = points
        .range(range)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if affected.is_empty() {
        return false;
    }
    for (point, _) in &affected {
        points.remove(point);
    }
    for ((file, line), condition) in affected {
        let next = if line > old {
            line - old + new
        } else {
            line.min(new + 1)
        };
        points.entry((file, next)).or_insert(condition);
    }
    true
}

impl Studio {
    // GPUI resets undo history when set_readonly(true) is called. Keep an
    // edited source's original entity and use a disposable view only for tabs
    // that are actually visited during this debug session.
    pub(super) fn prepare_debug_view(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(ix) else { return };
        if !self.debug.debugging() || !tab.is_source() || !tab.edited || tab.original.is_some() {
            return;
        }
        let state = tab.editor.read(cx);
        let position = state.cursor_position();
        let (editor, cursor, _) = self.make_editor(&tab.doc.path, state.value(), window, cx);
        editor.update(cx, |e, cx| {
            e.set_cursor_position(position, window, cx);
            e.set_readonly(true, cx);
        });
        let tab = &mut self.tabs[ix];
        tab.original = Some((
            std::mem::replace(&mut tab.editor, editor),
            std::mem::replace(&mut tab._cursor, cursor),
        ));
    }

    fn restore_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal_focus = if self.settings.is_some() || self.debug.inspector.prompt.is_some() {
            window.focused(cx)
        } else {
            None
        };
        for (ix, tab) in self.tabs.iter_mut().enumerate() {
            if let Some((editor, cursor)) = tab.original.take() {
                let position = tab.editor.read(cx).cursor_position();
                tab.editor = editor;
                tab._cursor = cursor;
                tab.editor
                    .update(cx, |e, cx| e.set_cursor_position(position, window, cx));
                if self.current == Some(ix)
                    && self.settings.is_none()
                    && self.debug.inspector.prompt.is_none()
                {
                    tab.editor.focus_handle(cx).focus(window, cx);
                }
            } else if tab.is_source() && !tab.editor.read(cx).is_editable() {
                tab.editor.update(cx, |e, cx| e.set_readonly(false, cx));
            }
        }
        if let Some(focus) = modal_focus {
            focus.focus(window, cx);
        }
    }

    pub(super) fn clear_breakpoints(&mut self, cx: &mut Context<Self>) {
        if self.debug.active() && !self.debug.paused() {
            return self.fail(self.tr("breakpoint_pause"), cx);
        }
        self.debug.markers.borrow_mut().points.clear();
        self.debug.saved_rows.clear();
        self.debug.points_open = false;
        self.error = None;
        for tab in &self.tabs {
            tab.editor.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub(super) fn goto_breakpoint(
        &mut self,
        path: &Path,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.debug.points_open = false;
        self.open(path, window, cx);
        if let Some(tab) = self.current.and_then(|i| self.tabs.get(i))
            && tab.doc.path == path
        {
            tab.editor.update(cx, |editor, cx| {
                editor.set_cursor_position(Position::new((line - 1) as u32, 0), window, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(super) fn toggle_breakpoint(&mut self, line: Option<usize>, cx: &mut Context<Self>) {
        let Some(tab) = self.current.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        if language(&tab.doc.path) != "Litrity" {
            return self.fail(self.tr("breakpoint_source"), cx);
        }
        if self.debug.active() && !self.debug.paused() {
            return self.fail(self.tr("breakpoint_pause"), cx);
        }
        let line = line.unwrap_or_else(|| tab.editor.read(cx).cursor_position().line as usize + 1);
        let point = (tab.doc.path.clone(), line);
        {
            let mut markers = self.debug.markers.borrow_mut();
            if markers.points.remove(&point).is_none() {
                markers.points.insert(point, String::new());
            }
        }
        tab.editor.update(cx, |_, cx| cx.notify());
        self.error = None;
        cx.notify();
    }

    pub(super) fn click_gutter(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event.button, MouseButton::Left | MouseButton::Right) || event.click_count != 1
        {
            return;
        }
        let Some(tab) = self.current.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        if language(&tab.doc.path) == "Litrity"
            && let Some(hit) = tab.editor.read(cx).hit_test(event.position)
            && matches!(hit.area, InputHitArea::Gutter { .. })
            && !hit.spacer
            && let Some(row) = hit.row
        {
            cx.stop_propagation();
            if event.button == MouseButton::Right || event.modifiers.shift {
                self.edit_condition(Some(row + 1), window, cx);
            } else {
                self.toggle_breakpoint(Some(row + 1), cx);
            }
        }
    }

    pub(super) fn select_frame(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.debug.paused() {
            return;
        }
        if self.debug.frames.get(ix).is_none() {
            return;
        };
        self.debug.selected = ix;
        self.refresh_values(cx);
        self.debug.reveal_pending = true;
        self.reveal_pending_frame(window, cx);
    }

    pub(crate) fn reveal_pending_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // GPUI always focuses an editor on set_cursor_position. Delay only
        // navigation, so a composing search or expression keeps focus.
        if !self.debug.reveal_pending
            || self.settings.is_some()
            || self.debug.inspector.prompt.is_some()
            || !self.debug.paused()
        {
            return;
        }
        self.debug.reveal_pending = false;
        let Some(frame) = self.debug.frames.get(self.debug.selected) else {
            return;
        };
        let line = frame.line;
        let path = frame.path.canonicalize();
        let Ok(path) = path else {
            return self.fail(self.tr("missing_source"), cx);
        };
        if !path.starts_with(&self.root) {
            return self.fail(self.tr("outside"), cx);
        }
        self.open(&path, window, cx);
        if let Some(tab) = self.current.and_then(|i| self.tabs.get(i))
            && tab.doc.path == path
        {
            if !tab.doc.unchanged().unwrap_or(false) {
                return self.fail(self.tr("source_changed"), cx);
            }
            self.debug.markers.borrow_mut().selected = Some((path, line));
            tab.editor.update(cx, |editor, cx| {
                editor.set_cursor_position(Position::new((line - 1) as u32, 0), window, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn clear_frame(&mut self, cx: &mut Context<Self>) {
        self.debug.resume_pending = false;
        self.debug.reveal_pending = false;
        self.debug.frames.clear();
        self.debug.inspector.reset_frame();
        self.debug.selected = 0;
        self.debug.markers.borrow_mut().selected = None;
        for tab in &self.tabs {
            tab.editor.update(cx, |_, cx| cx.notify());
        }
    }

    pub(super) fn pause_debug(&mut self, cx: &mut Context<Self>) {
        if self.debug.debugging()
            && self.debug.status == "running"
            && let Some(client) = &self.debug.client
        {
            if let Err(err) = client.pause() {
                return self.fail(err, cx);
            }
            self.debug.status = "pausing";
            cx.notify();
        }
    }

    pub(super) fn stop_debug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(client) = self.debug.client.as_ref() {
            client.terminate();
            self.debug.inspector.pid = None;
        }
        self.release_debug(window, cx);
    }

    pub(crate) fn release_debug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An attached client disconnects. An owned client terminates its child.
        // A native compiler that already started keeps its private lock until
        // it completes, but cannot launch a cancelled program or block editing.
        if self.debug.client.take().is_some() {
            self.debug.receiver.take();
            self.finish_console(None, window, cx);
            self.debug.attached_mode = None;
            self.finish_build("build_cancelled");
            self.clear_frame(cx);
            self.restore_editors(window, cx);
            self.debug.status = if self.debug.inspector.pid.take().is_some() {
                "disconnected"
            } else {
                "stopped"
            };
            cx.notify();
        }
    }

    pub(super) fn debug_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming
            || self.settings.is_some()
            || self.creation.is_some()
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        self.assist.panel = false;
        if let Some(client) = self.debug.client.as_ref() {
            if self.debug.paused() && self.debug.inspector.selecting.is_none() {
                let result = client.resume(
                    &self.debug.markers.borrow().points,
                    action,
                    self.debug.inspector.task,
                );
                if let Err(error) = result {
                    return self.fail(error, cx);
                }
                // Disable actions now, but keep the layout until the next poll.
                // A short step can replace the old stack in the same paint.
                self.debug.resume_pending = true;
                self.debug.status = "running";
                self.error = None;
                cx.notify();
            }
            return;
        }
        if action == Action::Out {
            return;
        }
        self.begin_debug(action, None, false, window, cx);
    }

    pub(crate) fn begin_debug(
        &mut self,
        action: Action,
        process: Option<attach::Process>,
        external: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.debug.active()
            || self.confirming
            || self.settings.is_some()
            || self.creation.is_some()
        {
            return;
        }
        if self.debug.status == "starting_host" {
            return;
        }
        self.debug.inspector.targets = None;
        let active = self.current.map(|ix| self.tabs[ix].doc.path.as_path());
        let Some(project) = process
            .as_ref()
            .map(|p| p.project.clone())
            .or_else(|| self.project.as_ref().map(|p| p.file.clone()))
            .or_else(|| debugger::project(&self.root, active))
        else {
            return self.fail(self.tr("debug_project"), cx);
        };
        let signature = self
            .tabs
            .iter()
            .find(|t| t.doc.needs_bom_removal())
            .map(|t| t.doc.path.clone())
            .or_else(|| {
                (!self.tabs.iter().any(|t| t.doc.path == project) && files::file_has_bom(&project))
                    .then(|| project.clone())
            });
        if let Some(path) = signature {
            self.open(&path, window, cx);
            let message = self.tr("save_without_bom").replace("{file}", &name(&path));
            return self.fail(message, cx);
        }
        let sources = self.tabs.iter().filter(|t| t.is_source());
        for tab in sources {
            if tab.dirty || tab.editor.read(cx).is_composing() {
                return self.fail(self.tr("save_debug"), cx);
            }
            if !tab.doc.unchanged().unwrap_or(false) {
                return self.fail(self.tr("source_changed"), cx);
            }
        }
        let ready = crate::core_tools::Tools::for_debug(&self.app_dir).is_ok_and(|tools| {
            self.debug.target != Target::Native
                || tools.single
                || self.app_dir.join("native-tools.json").is_file()
        });
        if process.is_none() && !ready {
            return self.fail(self.tr("missing_tools"), cx);
        }
        if external {
            let started = match attach::launch(&project, self.selection()) {
                Ok(receiver) => receiver,
                Err(err) => return self.fail(err, cx),
            };
            self.debug.output.clear();
            if self.debug.target == Target::Native {
                self.begin_build(&project, Job::Debug);
            } else {
                self.debug.build = BuildPane::default();
            }
            self.debug.exit_code = None;
            self.debug.truncated = false;
            self.debug.status = "starting_host";
            self.debug.panel = true;
            self.debug.inspector.targets = Some(Vec::new());
            self.error = None;
            self.debug.receiver = Some(cx.spawn_in(window, async move |weak, cx| {
                while let Ok(notice) = started.recv().await {
                    let finished = matches!(notice, Err(_) | Ok(attach::Launch::Exited(_)));
                    let update = weak.update_in(cx, |this, _, cx| {
                        if this.debug.active()
                            || !matches!(this.debug.status, "starting_host" | "host_started")
                        {
                            return;
                        }
                        match notice {
                            Ok(attach::Launch::Build(event)) => {
                                let built = matches!(event, debugger::Build::Product(_));
                                this.receive_build(event);
                                if built {
                                    this.finish_build("build_ok");
                                } else {
                                    this.debug.build.flush();
                                }
                            }
                            Ok(attach::Launch::Ready(targets)) => {
                                this.debug.status = "host_started";
                                if this.debug.inspector.targets.is_some() {
                                    this.debug.inspector.targets = Some(targets);
                                }
                            }
                            Ok(attach::Launch::Exited(code)) => {
                                this.debug.status =
                                    if code == 0 { "host_exited" } else { "failed" };
                                this.debug.exit_code = Some(code);
                                if this.debug.build.started.is_some() {
                                    this.finish_build("build_exit");
                                }
                                let key = if code == 0 { "into" } else { "start_debug" };
                                let label = if code == 0 {
                                    "host_quick_exit"
                                } else {
                                    "host_error"
                                };
                                this.debug.output = this
                                    .tr(label)
                                    .replace("{key}", &this.prefs.display_key(key, cx))
                                    .replace("{code}", &code.to_string())
                                    .into_bytes();
                                this.debug.inspector.targets = None;
                            }
                            Err(err) => {
                                this.finish_build("build_failed");
                                this.debug.status = "failed";
                                this.debug.inspector.targets = None;
                                this.fail(err, cx);
                            }
                        }
                        cx.notify();
                    });
                    if finished || update.is_err() {
                        break;
                    }
                }
            }));
            cx.notify();
            return;
        }
        let pid = process.as_ref().map(|p| p.pid);
        let debug_build =
            (pid.is_none() && self.debug.target == Target::Native).then(|| project.clone());
        let client = if let Some(process) = process {
            self.debug.attached_mode = Some(project::Selection {
                target: process.target,
                profile: process.profile,
            });
            attach::connect(process)
        } else {
            Client::launch(
                self.app_dir.clone(),
                project,
                self.selection(),
                &self.debug.markers.borrow().points,
                action,
            )
        };
        let client = match client {
            Ok(client) => client,
            Err(err) => return self.fail(err, cx),
        };
        self.error = None;
        if let Some(file) = debug_build {
            self.begin_build(&file, Job::Debug);
        } else if pid.is_none() || self.debug.status != "host_started" {
            self.debug.build = BuildPane::default();
        }
        self.debug.inspector.pid = pid;
        self.debug.client = Some(client);
        if let Some(ix) = self.current {
            self.prepare_debug_view(ix, window, cx);
            self.tabs[ix].editor.focus_handle(cx).focus(window, cx);
        }
        self.watch_job("starting", window, cx);
    }

    fn watch_job(&mut self, status: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.debug.output.clear();
        self.debug.console = console::Console {
            external: self.prefs.external_terminal,
            ..Default::default()
        };
        self.debug.truncated = false;
        self.debug.exit_code = None;
        self.debug.status = status;
        self.debug.panel = true;
        self.debug.points_open = false;
        self.language_menu = false;
        cx.notify();
        // Only an active session has a receiver or a timer. Child I/O and
        // compilation run off the UI thread.
        self.debug.receiver = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                let active =
                    this.update_in(cx, |studio, window, cx| studio.receive_debug(window, cx));
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn receive_debug(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.debug.resume_pending {
            self.clear_frame(cx);
            cx.notify();
        }
        if self.debug.console.bridge.is_some() {
            self.receive_terminal(window, cx);
        }
        for _ in 0..32 {
            let Some(event) = self.debug.client.as_ref().and_then(Client::next) else {
                break;
            };
            match event {
                Event::Building => self.debug.status = "building",
                Event::Build(event) => self.receive_build(event),
                Event::Running => {
                    self.finish_build("build_ok");
                    if self.debug.build.job == Job::Run {
                        self.debug.status = "plain_running";
                        if self.debug.build.automatic {
                            self.debug.build.show = false;
                        }
                        self.refresh(cx);
                    } else {
                        self.debug.status = "running";
                    }
                    self.start_console(window, cx);
                }
                Event::ReadInput => {
                    if self.debug.inspector.pid.is_some()
                        && self.debug.console.external
                        && self.debug.console.bridge.is_none()
                    {
                        self.start_console(window, cx);
                    }
                    self.request_input(window, cx);
                }
                Event::Paused(pause) => {
                    if let Some(bridge) = &self.debug.console.bridge {
                        bridge.output(format!("\n{}\n", self.tr("terminal_resume")).as_bytes());
                    }
                    let state = &mut self.debug.inspector;
                    state.task = pause.task;
                    state.stopped = pause.task;
                    state.threads = pause.threads;
                    state.threads_limited = pause.threads_limited;
                    state.limited = pause.limited;
                    state.selecting = None;
                    self.debug.frames = pause.frames;
                    self.debug.status = "paused";
                    self.debug.panel = true;
                    self.select_frame(0, window, cx);
                    if let Some(issue) = pause.error {
                        let detail = self.expression_error(&issue);
                        self.error = Some(self.tr("condition_error").replace("{error}", &detail));
                    }
                }
                Event::Selected(id, frames, limited) => {
                    if self.debug.inspector.selecting == Some(id) && self.debug.paused() {
                        self.debug.inspector.task = id;
                        self.debug.inspector.selecting = None;
                        self.debug.inspector.limited = limited;
                        self.debug.frames = frames;
                        self.select_frame(0, window, cx);
                    }
                }
                Event::Evaluated(result) => self.debug.inspector.accept(result),
                Event::Output(data) if self.debug.build.started.is_some() => {
                    self.debug.build.append(&data)
                }
                Event::Output(data) => {
                    if self.debug.build.automatic && self.debug.output.is_empty() {
                        self.debug.build.show = false;
                    }
                    if let Some(bridge) = &self.debug.console.bridge {
                        bridge.output(&data);
                    }
                    self.append_output(&data);
                }
                Event::Truncated if self.debug.build.started.is_some() => {
                    self.debug.build.truncated = true
                }
                Event::Truncated => self.debug.truncated = true,
                terminal => {
                    let code = if let Event::Finished(code) = &terminal {
                        Some(*code)
                    } else {
                        None
                    };
                    self.finish_console(code, window, cx);
                    self.clear_frame(cx);
                    self.debug.client.take();
                    self.debug.attached_mode = None;
                    self.debug.inspector.pid = None;
                    self.restore_editors(window, cx);
                    if self.debug.build.started.is_some() {
                        let key = match terminal {
                            Event::Finished(code) => {
                                self.debug.exit_code = Some(code);
                                if code == 0 { "build_ok" } else { "build_exit" }
                            }
                            Event::BuildBusy => "native_busy",
                            Event::Failure(message) => {
                                self.debug.build.line(&message);
                                "build_failed"
                            }
                            _ => "build_cancelled",
                        };
                        self.finish_build(key);
                        self.debug.status = match key {
                            "build_ok" => "build_ready",
                            "build_exit" => "build_exit",
                            "build_cancelled" => "stopped",
                            _ => "build_failed",
                        };
                        if self.debug.build.job != Job::Debug {
                            self.refresh(cx);
                        }
                        cx.notify();
                        return false;
                    }
                    self.debug.status = match terminal {
                        Event::Finished(code) => {
                            self.debug.exit_code = Some(code);
                            "finished"
                        }
                        Event::Failure(error) => {
                            if self.debug.build.automatic {
                                self.debug.build.show = false;
                            }
                            self.debug.output.extend(format!("\n{error}\n").as_bytes());
                            "failed"
                        }
                        Event::AttachFailed(kind) => {
                            let key = match kind {
                                std::io::ErrorKind::ResourceBusy => "host_busy",
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                                    "host_timeout"
                                }
                                _ => "host_unavailable",
                            };
                            self.debug.output = self.tr(key).into_bytes();
                            "failed"
                        }
                        Event::BuildBusy => {
                            self.debug.output = self.tr("native_busy").into_bytes();
                            "failed"
                        }
                        _ => "stopped",
                    };
                    cx.notify();
                    return false;
                }
            }
            cx.notify();
        }
        self.debug.build.flush();
        self.debug.active()
    }
}

#[cfg(test)]
mod tests {
    use super::{Points, shift_lines};
    use std::path::Path;

    #[test]
    fn moves_breakpoints_with_source_lines_and_preserves_other_files() {
        let file = Path::new("책장.lits");
        let point = |line| ((file.to_path_buf(), line), String::from("값 == 7"));
        let other = ((Path::new("other.lits").to_owned(), 12), String::new());
        let mut points = Points::from([point(2), point(12), point(15), other.clone()]);
        let initial = points.clone();
        assert!(shift_lines(&mut points, file, 11, 0, 11, 13));
        assert_eq!(
            points,
            Points::from([point(2), point(14), point(17), other.clone()])
        );
        shift_lines(&mut points, file, 11, 0, 13, 11);
        assert_eq!(points, initial);
        shift_lines(&mut points, file, 11, 8, 11, 12);
        assert_eq!(
            points,
            Points::from([point(2), point(12), point(16), other.clone()])
        );
        shift_lines(&mut points, file, 10, 0, 19, 10);
        assert_eq!(points, Points::from([point(2), point(11), other]));
    }
}
