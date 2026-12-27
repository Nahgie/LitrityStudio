use super::{Project, Target, create, directory, is_manifest};
use crate::*;
use gpui_kit::component::input::InputState;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Kind {
    File,
    Project,
}

pub(crate) struct Dialog {
    pub kind: Kind,
    pub base: PathBuf,
    pub input: Entity<InputState>,
    pub target: Target,
    pub release: bool,
    pub error: Option<String>,
    pub location_focus: FocusHandle,
    pub target_focus: FocusHandle,
    pub profile_focus: FocusHandle,
    pub cancel_focus: FocusHandle,
    pub create_focus: FocusHandle,
    _keys: Subscription,
    _input: Subscription,
}

impl Dialog {
    pub(crate) fn choose(&mut self, profile: bool, second: bool) {
        if profile {
            self.release = second;
        } else {
            self.target = if second { Target::Native } else { Target::Vm };
        }
    }
}

impl Studio {
    pub(crate) fn select_project(&mut self, project: Project) {
        if let Some(info) = &project.details {
            let selected = project
                .selected(&self.app_dir)
                .unwrap_or_else(|| info.defaults());
            self.debug.target = selected.target;
            self.debug.profile = selected.profile;
            self.expand_to(&info.source);
            if let Some(entry) = info.entry.as_ref().and_then(|p| p.parent()) {
                self.expand_to(entry);
            }
        }
        self.project = Some(project);
    }

    pub(crate) fn expand_to(&mut self, dir: &Path) {
        if !dir.starts_with(&self.root) || !directory(dir) {
            return;
        }
        self.expanded.extend(
            dir.ancestors()
                .take_while(|path| path.starts_with(&self.root))
                .map(Path::to_owned),
        );
    }

    pub(crate) fn reload_project(&mut self) {
        let previous = self
            .project
            .as_ref()
            .map(|p| &p.file)
            .filter(|f| f.is_file());
        let project = Project::discover(&self.root, previous.map(PathBuf::as_path));
        let changed = self.project.as_ref().map(|p| (&p.file, p.defaults()))
            != project.as_ref().map(|p| (&p.file, p.defaults()));
        if changed && !self.debug.active() {
            let mode = project
                .as_ref()
                .and_then(|p| p.selected(&self.app_dir))
                .unwrap_or_default();
            self.debug.target = mode.target;
            self.debug.profile = mode.profile;
        }
        self.project = project;
    }

    pub(crate) fn open_manifest(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if self.debug.active() {
            return self.fail(self.tr("stop_before_switch"), cx);
        }
        if path.parent() != Some(&self.root) {
            self.switch_folder(path, w, cx);
            return;
        }
        self.select_project(Project::open(path.clone()));
        self.refresh(cx);
        self.open(&path, w, cx);
        if let Some(path) = self
            .project
            .as_ref()
            .and_then(Project::entry)
            .map(Path::to_owned)
        {
            self.open(&path, w, cx);
        }
        self.schedule_analysis(true, cx);
    }

    pub(crate) fn create_dialog(&mut self, kind: Kind, w: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        if self.debug.active() {
            return self.fail(self.tr("stop_before_switch"), cx);
        }
        if kind == Kind::Project
            && self
                .tabs
                .iter()
                .any(|t| t.dirty || t.editor.read(cx).is_composing())
        {
            return self.fail(self.tr("dirty_folder"), cx);
        }
        self.dismiss_assistance();
        self.debug.inspector.targets = None;
        self.debug.points_open = false;
        self.language_menu = false;
        self.error = None;
        let base = match kind {
            Kind::File => self
                .current
                .and_then(|ix| self.tabs.get(ix))
                .filter(|tab| !is_manifest(&tab.doc.path))
                .and_then(|t| t.doc.path.parent())
                .or_else(|| {
                    self.project
                        .as_ref()?
                        .details
                        .as_ref()
                        .map(|d| d.source.as_path())
                        .filter(|p| directory(p))
                }),
            Kind::Project if self.project.is_some() => self.root.parent().filter(|p| directory(p)),
            Kind::Project => None,
        }
        .unwrap_or(&self.root)
        .to_owned();
        let placeholder = self.tr(if kind == Kind::Project {
            "project_example"
        } else {
            "file_example"
        });
        let input = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder));
        let changed = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(d) = &mut this.creation
            {
                d.error = None;
                cx.notify();
            }
        });
        let weak = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, w, cx| {
            let _ = weak.update(cx, |this, cx| this.creation_key(&event.keystroke, w, cx));
        });
        input.focus_handle(cx).focus(w, cx);
        self.creation = Some(Dialog {
            kind,
            base,
            input,
            target: Target::Vm,
            release: false,
            error: None,
            location_focus: cx.focus_handle().tab_stop(true),
            target_focus: cx.focus_handle().tab_stop(true),
            profile_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            create_focus: cx.focus_handle().tab_stop(true),
            _keys: keys,
            _input: changed,
        });
        cx.notify();
    }

    fn creation_key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.creation else { return };
        // A key without printable text (including Tab and Enter) is not
        // sufficient to detect an IME session. Respect the marked text.
        if d.input.read(cx).is_composing() {
            return;
        }
        let chord = key.unparse(cx.platform_info().os);
        let profile = d.profile_focus.is_focused(w);
        let choosing = profile || d.target_focus.is_focused(w);
        let location = d.location_focus.is_focused(w);
        let cancel = d.cancel_focus.is_focused(w);
        let activate = chord == "enter"
            || chord == "space" && (location || cancel || d.create_focus.is_focused(w));
        if matches!(chord.as_str(), "tab" | "shift-tab") {
            let input = d.input.focus_handle(cx);
            let mut order = vec![&input, &d.location_focus];
            if d.kind == Kind::Project {
                order.extend([&d.target_focus, &d.profile_focus]);
            }
            order.extend([&d.cancel_focus, &d.create_focus]);
            let current = order
                .iter()
                .position(|item| item.is_focused(w))
                .unwrap_or(0);
            let by = if key.modifiers.shift {
                order.len() - 1
            } else {
                1
            };
            order[(current + by) % order.len()].focus(w, cx);
        } else if choosing
            && matches!(
                chord.as_str(),
                "left" | "right" | "up" | "down" | "home" | "end" | "space"
            )
        {
            let other = match chord.as_str() {
                "home" => false,
                "end" => true,
                _ if profile => !d.release,
                _ => d.target == Target::Vm,
            };
            d.choose(profile, other);
            cx.notify();
        } else if chord == "escape" || activate && cancel {
            self.cancel_creation(w, cx);
        } else if activate && location {
            self.pick_location(w, cx);
        } else if activate {
            self.submit_creation(w, cx);
        } else if !settings::COMMANDS
            .iter()
            .any(|c| self.prefs.key(c.id).split_whitespace().next() == Some(chord.as_str()))
        {
            return;
        }
        cx.stop_propagation();
        w.prevent_default();
    }

    pub(crate) fn cancel_creation(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.creation = None;
        if let Some(tab) = self.current.and_then(|ix| self.tabs.get(ix)) {
            tab.editor.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    pub(crate) fn pick_location(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.creation else { return };
        let input = d.input.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, w, cx| {
                let Some(d) = &this.creation else { return };
                if d.input != input {
                    return;
                }
                let update = match result {
                    Ok(Ok(Some(paths))) => paths
                        .first()
                        .and_then(|p| p.canonicalize().ok())
                        .filter(|p| directory(p))
                        .ok_or_else(|| this.tr("no_folder"))
                        .and_then(|path| {
                            if d.kind == Kind::File && !path.starts_with(&this.root) {
                                Err(this.tr("outside"))
                            } else {
                                Ok(path)
                            }
                        })
                        .into(),
                    Ok(Ok(None)) => None,
                    _ => Some(Err(this.tr("no_folder"))),
                };
                if let Some(result) = update
                    && let Some(d) = &mut this.creation
                {
                    match result {
                        Ok(path) => {
                            d.base = path;
                            d.error = None;
                        }
                        Err(err) => d.error = Some(err),
                    }
                }
                input.focus_handle(cx).focus(w, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_creation(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.creation else { return };
        if dialog.input.read(cx).is_composing() || self.debug.active() {
            return;
        }
        let text = dialog.input.read(cx).value();
        let kind = dialog.kind;
        let created = match kind {
            Kind::File => create::file(&self.root, &dialog.base, &text),
            Kind::Project
                if self
                    .tabs
                    .iter()
                    .any(|t| t.dirty || t.editor.read(cx).is_composing()) =>
            {
                Err(files::FileError::Message("dirty_folder"))
            }
            Kind::Project => {
                let indent = if self.prefs.tabs {
                    "\t".to_owned()
                } else {
                    " ".repeat(self.prefs.width)
                };
                create::project(&dialog.base, &text, dialog.target, dialog.release, &indent)
            }
        };
        let path = match created {
            Ok(path) => path,
            Err(error) => {
                let msg = self.message(error);
                if let Some(d) = &mut self.creation {
                    d.error = Some(msg);
                    d.input.focus_handle(cx).focus(w, cx);
                }
                cx.notify();
                return;
            }
        };
        self.creation = None;
        if kind == Kind::Project {
            self.switch_folder(path, w, cx);
        } else {
            self.sidebar = true;
            if let Some(parent) = path.parent() {
                self.expand_to(parent);
            }
            if is_manifest(&path) {
                self.reload_project();
            }
            self.refresh(cx);
            self.open(&path, w, cx);
            self.schedule_analysis(true, cx);
        }
    }
}
