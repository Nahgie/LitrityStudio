#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

extern crate gpui_kit as gpui;
mod assist;
mod blocks;
mod changes;
mod core_tools;
mod debug_ui;
mod debugger;
mod files;
mod highlight;
mod icons;
mod locale;
mod native_command;
mod project;
mod settings;
mod syntax;
mod terminal;
mod ui;

use files::{Document, Entry, entries, language, name};
use gpui_kit::component::{
    Theme, ThemeMode,
    input::{EditorState, InputEditsEvent, InputEvent, Rope, TabSize},
};
use gpui_kit::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// A cross-compiled test runner can mount the workspace at a different path.
#[cfg(test)]
fn test_crate() -> PathBuf {
    // Cargo can reuse a test binary across copies sharing a target directory.
    // Prefer the manifest of the running command over the baked-in location.
    std::env::var_os("LITRITY_STUDIO_TEST_CRATE")
        .or_else(|| std::env::var_os("CARGO_MANIFEST_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

#[cfg(test)]
fn test_bookshelf() -> PathBuf {
    let root = test_crate();
    let fixture = root.join("Bookshelf");
    if fixture.is_dir() {
        fixture
    } else {
        root.parent().unwrap().join("LitrityTest/Studio/Bookshelf")
    }
}

#[cfg(test)]
mod frame_probe {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    thread_local! {
        pub(crate) static WORKSPACE_DRAWS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static RENDER_TIMES: RefCell<Option<Vec<(Instant, f32)>>> = const { RefCell::new(None) };
    }

    pub(crate) fn count_workspace_draw() {
        WORKSPACE_DRAWS.set(WORKSPACE_DRAWS.get() + 1);
    }

    pub(crate) fn sample_frame(t: f32) {
        RENDER_TIMES.with_borrow_mut(|log| {
            if let Some(frames) = log
                && frames.len() < 1024
                && frames.last().is_none_or(|&(_, previous)| t > previous)
            {
                frames.push((Instant::now(), t));
            }
        });
    }
}

gpui_kit::actions!(
    studio,
    [
        SaveFile,
        CreateFile,
        CreateProject,
        BuildProject,
        RunWithoutDebugging,
        CloseFile,
        NextFile,
        NextProblem,
        Suggest,
        ListMembers,
        ParameterInfo,
        PrevFile,
        ToggleExplorer,
        OpenFolder,
        OpenFile,
        ToggleTheme,
        OpenSettings,
        ToggleBreakpoint,
        EditCondition,
        AddWatch,
        AttachProcess,
        StartDebug,
        PauseDebug,
        StepInto,
        StepOver,
        StepOut,
        StopDebug,
        CloseStudio
    ]
);

struct Tab {
    doc: Document,
    tracked: Option<assist::Tracked>,
    hints: highlight::Hints,
    editor: Entity<EditorState>,
    saved: Rope,
    dirty: bool,
    edited: bool,
    original: Option<(Entity<EditorState>, Subscription)>,
    _events: Subscription,
    touched: Option<changes::Edges>,
    _cursor: Subscription,
}

impl Tab {
    fn is_source(&self) -> bool {
        self.doc.is_source()
    }
}

struct Studio {
    root: PathBuf,
    project: Option<project::Project>,
    creation: Option<project::Dialog>,
    expanded: HashSet<PathBuf>,
    tree: Vec<Entry>,
    tabs: Vec<Tab>,
    current: Option<usize>,
    sidebar: bool,
    idle_title: Option<Entity<ui::IdleTitle>>,
    editor_header: Option<Entity<ui::EditorHeader>>,
    native_title_dirty: bool,
    languages: locale::Languages,
    app_dir: PathBuf,
    language_menu: bool,
    prefs: settings::Preferences,
    settings: Option<settings::Dialog>,
    default_font: SharedString,
    error: Option<String>,
    focus: FocusHandle,
    tab_scroll: ScrollHandle,
    confirming: bool,
    debug: debug_ui::DebugState,
    assist: assist::Assist,
}

fn select_theme(prefs: &settings::Preferences, default_font: &SharedString, cx: &mut App) {
    let dark = prefs.dark;
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    Theme::update(cx, |theme| {
        theme.mono_font_size = px(f32::from(prefs.font_size));
        theme.mono_font_family = if prefs.family.is_empty() {
            default_font.clone()
        } else {
            prefs.family.clone().into()
        };
        highlight::palette(theme, dark);
        theme.colors.caret = rgb(if dark { 0x6bd5c1 } else { 0x007768 }).into();
    });
}

impl Studio {
    fn tr(&self, key: &str) -> String {
        self.languages.current().text(key)
    }

    fn message(&self, err: files::FileError) -> String {
        match err {
            files::FileError::Message(key) => self.tr(key),
            files::FileError::System(err) => err.to_string(),
        }
    }

    fn store_preferences(&mut self, cx: &mut Context<Self>) {
        self.refresh_title(cx);
        if self
            .prefs
            .save(&self.app_dir, &self.languages.current().code)
            .is_err()
        {
            self.fail(self.tr("save_settings"), cx);
        }
    }

    fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app_dir = std::env::current_exe()
            .expect("executable location")
            .parent()
            .unwrap()
            .to_owned();
        #[cfg(test)]
        let app_dir = std::env::var_os("LITRITY_STUDIO_ANALYSIS_TOOLS")
            .map(PathBuf::from)
            .unwrap_or(app_dir);
        let (languages, _) = locale::Languages::load(&app_dir);
        let prefs = settings::Preferences::parse(&settings::read(&app_dir), cx);
        let default_font = Theme::global(cx).mono_font_family.clone();
        gpui_kit::component::set_locale(&languages.current().code);
        select_theme(&prefs, &default_font, cx);
        prefs.install(cx);
        let mut studio = Self {
            root: PathBuf::new(),
            project: None,
            creation: None,
            expanded: HashSet::new(),
            tree: Vec::new(),
            tabs: Vec::new(),
            current: None,
            sidebar: true,
            idle_title: None,
            editor_header: None,
            native_title_dirty: false,
            prefs,
            settings: None,
            default_font,
            languages,
            app_dir,
            language_menu: false,
            error: None,
            focus: cx.focus_handle(),
            tab_scroll: ScrollHandle::new(),
            confirming: false,
            debug: debug_ui::DebugState::default(),
            assist: assist::Assist::default(),
        };
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |studio, cx| {
                if studio.tabs.iter().any(|tab| tab.dirty) {
                    studio.request_close(None, window, cx);
                    false
                } else {
                    studio.release_debug(window, cx);
                    true
                }
            })
            .unwrap_or(true)
        });
        studio.switch_folder(path, window, cx);
        if let Some(file) = &studio.languages.invalid {
            studio.error = Some(studio.tr("bad_translation").replace("{file}", file));
        }
        studio
    }

    fn switch_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.debug.active() {
            return self.fail(self.tr("stop_before_switch"), cx);
        }
        if self.tabs.iter().any(|tab| tab.dirty) {
            return self.fail(self.tr("dirty_folder"), cx);
        }
        let Ok(folder) = folder.canonicalize() else {
            return self.fail(self.tr("no_folder"), cx);
        };
        let initial_file = folder.is_file().then(|| folder.clone());
        let root = initial_file
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&folder)
            .to_owned();
        if let Err(err) = entries(&root, 0) {
            return self.fail(err, cx);
        }
        self.tabs.clear();
        self.assist = assist::Assist::default();
        self.debug.reset();
        self.current = None;
        self.root = root;
        self.expanded.clear();
        self.expanded.insert(self.root.clone());
        self.expanded.insert(self.root.join("src"));
        self.project = None;
        if let Some(project) = project::Project::discover(&self.root, initial_file.as_deref()) {
            self.select_project(project);
        }
        self.sidebar = true;
        self.focus.focus(window, cx);
        self.refresh(cx);
        if let Some(path) = initial_file {
            self.open(&path, window, cx);
            if project::is_manifest(&path)
                && let Some(entry) = self
                    .project
                    .as_ref()
                    .and_then(project::Project::entry)
                    .map(Path::to_owned)
            {
                self.open(&entry, window, cx);
            }
        } else {
            let sample = self.root.join("Bookshelf.litsproj");
            if name(&self.root) == "Bookshelf" && sample.is_file() {
                for path in ["src/main.lits", "src/catalog.lits", "Bookshelf.litsproj"] {
                    self.open(&self.root.join(path), window, cx);
                }
                self.activate(0, window, cx);
            } else if let Some(project) = &self.project {
                let entry = project.entry().unwrap_or(&project.file).to_owned();
                self.open(&entry, window, cx);
            } else {
                for path in ["main.lits", "src/main.lits"] {
                    let path = self.root.join(path);
                    if path.is_file() {
                        self.open(&path, window, cx);
                        break;
                    }
                }
            }
        }
        self.title(window);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.tree.clear();
        self.error = None;
        if self.expanded.contains(&self.root) {
            let mut stack = vec![Entry {
                path: self.root.clone(),
                depth: 0,
                folder: true,
            }];
            while let Some(entry) = stack.pop() {
                if entry.folder && self.expanded.contains(&entry.path) {
                    let depth = if entry.path == self.root {
                        0
                    } else {
                        entry.depth + 1
                    };
                    match entries(&entry.path, depth) {
                        Ok(children) => stack.extend(children.into_iter().rev()),
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
                if entry.path != self.root {
                    self.tree.push(entry);
                }
            }
        }
        cx.notify();
    }

    fn toggle_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
        }
        self.refresh(cx);
    }

    fn fail(&mut self, message: impl ToString, cx: &mut Context<Self>) {
        self.error = Some(message.to_string());
        cx.notify();
    }

    fn title(&mut self, window: &mut Window) {
        // Opening, switching, saving and closing tabs all publish a title.
        self.editor_header = None;
        let folder = name(&self.root);
        let title = if let Some(i) = self.current {
            let tab = &self.tabs[i];
            self.native_title_dirty = tab.dirty;
            let mark = if tab.dirty { "● " } else { "" };
            format!(
                "{mark}{}  —  {folder}  —  Litrity Studio",
                name(&tab.doc.path)
            )
        } else {
            self.native_title_dirty = false;
            format!("{folder}  —  Litrity Studio")
        };
        window.set_window_title(&title);
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.end_fields(cx);
        self.dismiss_assistance();
        self.prepare_debug_view(ix, window, cx);
        if let Some(tab) = self.tabs.get(ix) {
            self.current = Some(ix);
            if self.settings.is_none()
                && self.creation.is_none()
                && self.debug.inspector.prompt.is_none()
            {
                tab.editor.focus_handle(cx).focus(window, cx);
            }
            self.tab_scroll.scroll_to_item(ix);
            self.title(window);
            self.error = None;
            cx.notify();
        }
    }

    fn make_editor(
        &self,
        path: &Path,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<EditorState>, Subscription, highlight::Hints) {
        let lang = language(path);
        let marks = self.debug.marks(path.to_path_buf());
        let weak = cx.weak_entity();
        let mut hints = highlight::Hints::default();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .folding(false)
                .tab_size(self.prefs.tab_size())
                .virtual_indentation(true)
                .show_whitespaces(self.prefs.whitespace)
                .default_value(text);
            self.prefs.apply_marks(&mut state, cx);
            if lang == "Litrity" {
                hints = highlight::attach(&mut state);
                assist::install(&mut state, weak, path, self.prefs.assistance);
                state.create_line_decorations_collection(marks, cx);
            }
            state
        });
        // Only compare positions here. Counting characters on each editor
        // notification would rescan the line even when the caret stays put.
        let caret = |state: &EditorState| {
            use gpui_kit::component::input::RopeExt;
            (
                state.text().offset_to_point(state.cursor()),
                state.virtual_indent_columns(),
            )
        };
        let mut position = caret(editor.read(cx));
        let mut composing = false;
        let mut popup = None;
        let cursor = cx.observe_in(&editor, window, move |this, editor, w, cx| {
            let state = editor.read(cx);
            let next = caret(state);
            let menu = state.completion_items();
            let next_popup = menu.open.then(|| (menu.revision(), state.scroll_offset()));
            let finished = composing && !state.is_composing();
            composing = state.is_composing();
            if popup != next_popup {
                popup = next_popup;
                cx.notify();
            }
            if finished {
                this.composition_ended(cx);
            }
            if position != next {
                position = next;
                this.on_signature_move(&editor, w, cx);
                cx.notify();
            }
        });
        (editor, cursor, hints)
    }

    fn open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|tab| tab.doc.path == path) {
            return self.activate(ix, window, cx);
        }
        let doc = match Document::load(&self.root, path) {
            Ok(doc) => doc,
            Err(err) => return self.fail(format!("{}  ·  {}", name(path), self.message(err)), cx),
        };
        let (editor, cursor, hints) = self.make_editor(&doc.path, doc.text().into(), window, cx);
        let events = cx.subscribe_in(
            &editor,
            window,
            |this, editor, event: &InputEditsEvent, window, cx| {
                let Some(index) = this.tabs.iter().position(|t| &t.editor == editor) else {
                    return;
                };
                let tab = &mut this.tabs[index];
                let edges = changes::Edges::batch(event.edits());
                let text = event
                    .edits()
                    .last()
                    .map(|(_, text)| text)
                    .unwrap_or_else(|| editor.read(cx).text());
                let touched = tab.touched.get_or_insert(edges);
                touched.combine(edges);
                let dirty = !touched.matches(&tab.saved, text);
                let changed = tab.dirty != dirty;
                tab.dirty = dirty;
                tab.edited = true;
                if tab.tracked.is_some() && this.debug.move_breakpoints(&tab.doc.path, event) {
                    cx.notify();
                }
                if !dirty {
                    tab.touched = None;
                    this.debug.finish_edits(&tab.doc.path, true);
                }
                this.record_edit(index, edges, event, window, cx);
                if changed {
                    if this.current != Some(index) {
                        this.editor_header = None;
                    }
                    cx.notify();
                }
            },
        );
        let tracked = self.assist.track(&doc.path);
        let analyze = tracked.is_some();
        self.tabs.push(Tab {
            doc,
            tracked,
            hints,
            saved: editor.read(cx).text().clone(),
            editor,
            dirty: false,
            edited: false,
            original: None,
            _events: events,
            touched: None,
            _cursor: cursor,
        });
        if analyze {
            self.schedule_analysis(false, cx);
        }
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn save(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tab = &mut self.tabs[ix];
        if tab.dirty || (tab.doc.needs_bom_removal() && !self.debug.active()) {
            let value = tab.editor.read(cx).value();
            if let Err(err) = tab.doc.save(value.as_ref()) {
                let file = name(&tab.doc.path);
                let msg = format!("{}  ·  {}", file, self.message(err));
                self.fail(msg, cx);
                return false;
            }
            // A BOM may also arrive as the first character of a paste. Only
            // match the editor to disk after the conflict-safe write succeeded.
            if tab.is_source() && value.starts_with('\u{feff}') {
                let units = value.chars().take_while(|c| *c == '\u{feff}').count();
                tab.editor.update(cx, |e, cx| {
                    e.replace_text_in_range(Some(0..units), "", window, cx);
                });
            }
            tab.saved = tab.editor.read(cx).text().clone();
            tab.dirty = false;
            tab.touched = None;
            self.debug.finish_edits(&tab.doc.path, false);
            let source = tab.is_source();
            if project::is_manifest(&tab.doc.path) {
                self.reload_project();
            }
            if source {
                self.schedule_analysis(true, cx);
            }
        }
        self.title(window);
        self.error = None;
        cx.notify();
        true
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.current.unwrap_or(0);
        let tab = self.tabs.remove(ix);
        self.debug.finish_edits(&tab.doc.path, tab.dirty);
        if tab.tracked.is_some() {
            self.schedule_analysis(false, cx);
        }
        if self.tabs.is_empty() {
            self.current = None;
            self.title(window);
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.activate(
                if old > ix {
                    old - 1
                } else {
                    old.min(self.tabs.len() - 1)
                },
                window,
                cx,
            );
        }
    }

    fn request_close(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming {
            return;
        }
        let dirty: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, tab)| tab.dirty && ix.is_none_or(|n| n == *i))
            .map(|(i, _)| i)
            .collect();
        if dirty.is_empty() {
            if let Some(i) = ix {
                self.close_tab(i, window, cx);
            } else {
                self.release_debug(window, cx);
                window.remove_window();
            }
            return;
        }
        self.confirming = true;
        let msg = if dirty.len() == 1 {
            self.tr("confirm_file")
                .replace("{file}", &name(&self.tabs[dirty[0]].doc.path))
        } else {
            self.tr("confirm_all")
                .replace("{count}", &dirty.len().to_string())
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &msg,
            None,
            &[
                PromptButton::ok(self.tr("save")),
                PromptButton::new(self.tr("discard")),
                PromptButton::cancel(self.tr("cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await.ok();
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming = false;
                match choice {
                    Some(0) => {
                        for i in dirty {
                            if !this.save(i, window, cx) {
                                return;
                            }
                        }
                    }
                    Some(1) => {}
                    _ => return,
                }
                if let Some(i) = ix {
                    this.close_tab(i, window, cx);
                } else {
                    this.release_debug(window, cx);
                    window.remove_window();
                }
            });
        })
        .detach();
    }

    fn pick(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    if !folder && let Ok(input) = path.canonicalize() {
                        if project::is_manifest(&input) {
                            this.open_manifest(input, window, cx);
                        } else if input.starts_with(&this.root) {
                            this.open(&input, window, cx);
                        } else {
                            this.switch_folder(input, window, cx);
                        }
                    } else {
                        this.switch_folder(path, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.current {
            let count = self.tabs.len();
            self.activate(
                (ix + if forward { 1 } else { count - 1 }) % count,
                window,
                cx,
            );
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.prefs.dark = !self.prefs.dark;
        select_theme(&self.prefs, &self.default_font, cx);
        self.store_preferences(cx);
        cx.notify();
    }
}

fn initial_path() -> PathBuf {
    if let Some(path) = std::env::args_os().nth(1) {
        return path.into();
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let beside_app = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("Bookshelf")));
    beside_app
        .into_iter()
        .chain([cwd.join("Bookshelf")])
        .find(|dir| dir.join("Bookshelf.litsproj").is_file())
        .unwrap_or(cwd)
}

fn window_options() -> WindowOptions {
    // The settings motion lasts less than a second and requests frames only
    // while running. Let the display clock drive it even before focus arrives.
    // Keep GPUI's power-saving and thermal protections.
    WindowOptions {
        inactive_frame_interval: None,
        ..gpui_kit::component::TitleBar::window_options()
    }
}

fn quit_on_last_window(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--studio-terminal") {
        std::process::exit(terminal::run(args.skip(1)).map_or(2, |_| 0));
    }
    if let Some(mode) = args
        .next()
        .filter(|arg| arg == "--debug-host" || arg == "--debug-host-report")
    {
        use debugger::attach;
        let target = args.next().and_then(|s| attach::parse_backend(s.to_str()?));
        let app = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned));
        let project = args.next();
        let profile = match args.next() {
            None => Some(project::Profile::Debug),
            Some(arg) => arg.to_str().and_then(project::Profile::parse),
        };
        let (Some(app), Some(target), Some(project), Some(profile), None) =
            (app, target, project, profile, args.next())
        else {
            std::process::exit(2);
        };
        let status = attach::host(
            &app,
            Path::new(&project),
            project::Selection { target, profile },
            mode == "--debug-host-report",
        )
        .unwrap_or_else(|error| {
            eprintln!("{error}");
            2
        });
        std::process::exit(status);
    }
    let root = initial_path();
    gpui_kit::application()
        .with_assets(icons::StudioAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            quit_on_last_window(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1210.), px(794.)),
                        cx,
                    ))),
                    window_min_size: Some(size(px(700.), px(440.))),
                    ..window_options()
                },
                cx,
                move |window, cx| {
                    cx.activate(true);
                    cx.new(|cx| Studio::new(root, window, cx))
                },
            )
            .detach_and_log_err(cx);
        });
}
