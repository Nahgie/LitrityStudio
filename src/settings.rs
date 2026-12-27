use super::*;
use gpui_kit::component::input::{GoToDefinition, ShowHover};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};

pub(crate) mod commands;
pub(crate) mod licenses;

pub(super) const SETTINGS: &str = "litrity-studio.settings.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub dark: bool,
    pub assistance: bool,
    pub external_terminal: bool,
    pub native_commands: native_command::Profiles,
    pub core: Option<PathBuf>,
    pub whitespace: bool,
    pub space_opacity: u8,
    pub tab_opacity: u8,
    pub tabs: bool,
    pub width: usize,
    pub family: String,
    pub font_size: u8,
    pub keys: BTreeMap<String, String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            dark: true,
            assistance: true,
            external_terminal: false,
            native_commands: Default::default(),
            core: None,
            whitespace: false,
            space_opacity: 55,
            tab_opacity: 65,
            tabs: false,
            width: 4,
            family: String::new(),
            font_size: 15,
            keys: BTreeMap::new(),
        }
    }
}

pub(super) fn read(dir: &Path) -> Value {
    read_object(dir).unwrap_or_else(|_| json!({}))
}

pub(super) fn read_object(dir: &Path) -> io::Result<Value> {
    let path = dir.join(SETTINGS);
    match path.symlink_metadata() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(err) => return Err(err),
        Ok(info) if !info.is_file() || info.len() > 256 * 1024 => {
            return Err(io::ErrorKind::InvalidData.into());
        }
        _ => {}
    }
    let data = serde_json::from_slice::<Value>(&fs::read(path)?)?;
    data.is_object()
        .then_some(data)
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

pub(super) fn write_object(dir: &Path, data: &Value) -> io::Result<()> {
    let path = dir.join(SETTINGS);
    let temp = dir.join(format!(".{SETTINGS}.{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        let pretty = serde_json::to_vec_pretty(data)?;
        if pretty.len() > 256 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.write_all(&pretty)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

impl Preferences {
    pub(crate) fn apply_marks(&self, editor: &mut EditorState, cx: &mut Context<EditorState>) {
        editor.set_whitespace_opacity(self.space_opacity, self.tab_opacity, cx);
    }

    pub(crate) fn parse(data: &Value, cx: &App) -> Self {
        let mut prefs = Self {
            dark: data["theme"] != "light",
            assistance: data["languageTools"].as_bool().unwrap_or(true),
            external_terminal: data["terminal"] == "external",
            native_commands: native_command::Profiles::read(data).unwrap_or_default(),
            core: crate::core_tools::selection(data),
            whitespace: data["showWhitespace"].as_bool().unwrap_or(false),
            tabs: data["indentStyle"] == "tabs",
            width: data["tabWidth"]
                .as_u64()
                .filter(|n| (1..=8).contains(n))
                .unwrap_or(4) as usize,
            font_size: data["fontSize"]
                .as_u64()
                .filter(|n| (10..=32).contains(n))
                .unwrap_or(15) as u8,
            ..Self::default()
        };
        // Early previews stored transparency, so preserve the visual result
        // of those values while switching to an increasing opacity scale.
        let percent = |name: &str| data[name].as_u64().filter(|n| *n <= 100).map(|n| n as u8);
        for (name, legacy, field) in [
            (
                "spaceOpacity",
                "spaceTransparency",
                &mut prefs.space_opacity,
            ),
            ("tabOpacity", "tabTransparency", &mut prefs.tab_opacity),
        ] {
            if let Some(value) = percent(name).or_else(|| percent(legacy).map(|v| 100 - v)) {
                *field = value;
            }
        }
        if let Some(family) = data["fontFamily"]
            .as_str()
            .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
        {
            prefs.family = family.trim().to_owned();
        }
        if let Some(bindings) = data["shortcuts"].as_object() {
            for command in COMMANDS {
                if let Some(value) = bindings.get(command.id).and_then(Value::as_str)
                    && let Some(key) = valid_key(value, cx)
                    && !editor_reserved(&key, cx)
                {
                    prefs.keys.insert(command.id.into(), key);
                }
            }
        }
        // A new default can occupy a binding from an older installation.
        // Remove just the collisions, including any exposed by restoring a
        // default. Valid swaps and unrelated custom bindings remain intact.
        while !prefs.keys.is_empty() {
            let collisions: Vec<_> = prefs
                .keys
                .iter()
                .filter(|(id, key)| {
                    COMMANDS
                        .iter()
                        .any(|cmd| cmd.id != id.as_str() && overlap(key, prefs.key(cmd.id)))
                })
                .map(|(id, _)| id.clone())
                .collect();
            if collisions.is_empty() {
                break;
            }
            for id in collisions {
                prefs.keys.remove(&id);
            }
        }
        prefs
    }

    pub(crate) fn save(&self, dir: &Path, language: &str) -> io::Result<()> {
        // A broken or newer configuration remains intact until repaired.
        let mut data = read_object(dir)?;
        data["language"] = json!(language);
        data["theme"] = json!(if self.dark { "dark" } else { "light" });
        data["showWhitespace"] = json!(self.whitespace);
        data["spaceOpacity"] = json!(self.space_opacity);
        data["tabOpacity"] = json!(self.tab_opacity);
        data["indentStyle"] = json!(if self.tabs { "tabs" } else { "spaces" });
        data["tabWidth"] = json!(self.width);
        data["fontFamily"] = json!(self.family);
        data["fontSize"] = json!(self.font_size);
        data["shortcuts"] = json!(&self.keys);
        self.native_commands
            .write(&mut data)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        data["languageTools"] = json!(self.assistance);
        data["terminal"] = json!(if self.external_terminal {
            "external"
        } else {
            "internal"
        });
        if let Some(obj) = data.as_object_mut() {
            obj.remove("spaceTransparency");
            obj.remove("tabTransparency");
            obj.remove("coreDirectory");
            if let Some(path) = &self.core {
                obj.insert("compilerDirectory".into(), json!(path));
            } else {
                obj.remove("compilerDirectory");
            }
        }
        write_object(dir, &data)
    }

    pub(crate) fn tab_size(&self) -> TabSize {
        TabSize {
            tab_size: self.width,
            hard_tabs: self.tabs,
        }
    }

    pub(crate) fn key(&self, id: &str) -> &str {
        self.keys
            .get(id)
            .map(String::as_str)
            .or_else(|| {
                COMMANDS
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.default)
            })
            .unwrap_or("")
    }

    pub(crate) fn display_key(&self, id: &str, cx: &App) -> String {
        self.key(id)
            .split_whitespace()
            .map(|key| Self::display_stroke(key, cx))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn display_stroke(value: &str, cx: &App) -> String {
        let os = cx.platform_info().os;
        let Ok(k) = Keystroke::parse_with_os(value, os) else {
            return value.to_owned();
        };
        if cfg!(target_os = "macos") {
            return k.display(os).to_string();
        }
        let mut parts = Vec::new();
        if k.modifiers.control {
            parts.push("Ctrl");
        }
        if k.modifiers.alt {
            parts.push("Alt");
        }
        if k.modifiers.platform {
            parts.push(if cfg!(windows) { "Win" } else { "Super" });
        }
        if k.modifiers.shift {
            parts.push("Shift");
        }
        let key = match k.key.as_str() {
            "pageup" => "Page Up".to_owned(),
            "pagedown" => "Page Down".to_owned(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        };
        parts.push(&key);
        parts.join("+")
    }

    pub(crate) fn install(&self, cx: &mut App) {
        let actions = COMMANDS
            .iter()
            .map(|c| (c.action)().as_any().type_id())
            .collect::<HashSet<_>>();
        let mut bindings = cx
            .key_bindings()
            .borrow()
            .bindings()
            .filter(|b| !actions.contains(&b.action().as_any().type_id()))
            .cloned()
            .collect::<Vec<_>>();
        for command in COMMANDS {
            if let Ok(binding) = KeyBinding::load(
                self.key(command.id),
                (command.action)(),
                None,
                false,
                None,
                cx,
            ) {
                bindings.push(binding);
            }
        }
        cx.key_bindings().borrow_mut().clear();
        cx.bind_keys(bindings);
    }
}

pub(super) struct Command {
    pub id: &'static str,
    pub default: &'static str,
    action: fn() -> Box<dyn gpui_kit::Action>,
}

macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

macro_rules! command {
    ($id:literal,$default:expr,$action:ident) => {
        Command {
            id: $id,
            default: $default,
            action: || Box::new($action),
        }
    };
}

pub(super) const COMMANDS: &[Command] = &[
    command!("save_file", primary!("s"), SaveFile),
    command!("new_file", primary!("n"), CreateFile),
    command!("new_project", primary!("shift-n"), CreateProject),
    command!("build_project", primary!("shift-b"), BuildProject),
    command!("open_file", primary!("o"), OpenFile),
    command!("open_folder", primary!("shift-o"), OpenFolder),
    command!("close_file", primary!("w"), CloseFile),
    command!("next_file", "ctrl-tab", NextFile),
    command!("prev_file", "ctrl-shift-tab", PrevFile),
    command!("toggle_explorer", primary!("b"), ToggleExplorer),
    command!("toggle_theme", primary!("shift-l"), ToggleTheme),
    command!("settings", primary!(","), OpenSettings),
    command!("complete", "ctrl-space", Suggest),
    command!("list_members", "ctrl-j", ListMembers),
    command!("parameters", "ctrl-shift-space", ParameterInfo),
    command!("quick_info", "ctrl-k ctrl-i", ShowHover),
    command!("definition", "f12", GoToDefinition),
    command!("next_problem", "alt-f8", NextProblem),
    command!("start_debug", "f5", StartDebug),
    command!("run_no_debug", "ctrl-f5", RunWithoutDebugging),
    command!("pause", "f6", PauseDebug),
    command!("stop", "shift-f5", StopDebug),
    command!("breakpoint", "f9", ToggleBreakpoint),
    command!("condition", "shift-f9", EditCondition),
    command!("add_watch", primary!("shift-e"), AddWatch),
    command!("attach", primary!("alt-p"), AttachProcess),
    command!("over", "f10", StepOver),
    command!("into", "f11", StepInto),
    command!("out", "shift-f11", StepOut),
    command!("close_studio", primary!("q"), CloseStudio),
];

// A single stroke also conflicts with the prefix of e.g. Ctrl+K Ctrl+I.
fn overlap(a: &str, b: &str) -> bool {
    a.split_ascii_whitespace()
        .zip(b.split_ascii_whitespace())
        .all(|(x, y)| x == y)
}

fn editor_reserved(value: &str, cx: &App) -> bool {
    if COMMANDS.iter().any(|command| command.default == value) {
        return false;
    }
    let Ok(key) = Keystroke::parse_with_os(value, cx.platform_info().os) else {
        return true;
    };
    let actions = COMMANDS
        .iter()
        .map(|cmd| (cmd.action)().as_any().type_id())
        .collect::<HashSet<_>>();
    cx.key_bindings().borrow().bindings().any(|binding| {
        !actions.contains(&binding.action().as_any().type_id())
            && binding
                .match_keystrokes(std::slice::from_ref(&key))
                .is_some()
    })
}

fn valid_key(value: &str, cx: &App) -> Option<String> {
    if value.len() > 64
        || value.chars().any(char::is_control)
        || value.split_whitespace().count() != 1
        || value.contains("->")
    {
        return None;
    }
    let os = cx.platform_info().os;
    let stroke = Keystroke::parse_with_os(value, os).ok()?;
    let m = stroke.modifiers;
    let function = stroke
        .key
        .strip_prefix('f')
        .and_then(|s| s.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if !(m.control || m.alt || m.platform || function)
        || stroke.key == "escape"
        || stroke.key.is_empty()
        || stroke.is_modifier_key()
    {
        return None;
    }
    if (m.control || m.platform)
        && !m.alt
        && matches!(stroke.key.as_str(), "a" | "c" | "v" | "x" | "y" | "z")
    {
        return None;
    }
    Some(stroke.unparse(os))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Space,
    Font,
    Theme,
    Core,
    Build,
    Terminal,
    Keys,
    Licenses,
}

impl Page {
    fn adjacent(self, reverse: bool) -> Self {
        use Page::*;
        match (self, reverse) {
            (Licenses, false) | (Font, true) => Space,
            (Space, false) | (Theme, true) => Font,
            (Font, false) | (Core, true) => Theme,
            (Theme, false) | (Build, true) => Core,
            (Core, false) | (Terminal, true) => Build,
            (Build, false) | (Keys, true) => Terminal,
            (Terminal, false) | (Licenses, true) => Keys,
            (Keys, false) | (Space, true) => Licenses,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Space => "space_tab",
            Self::Font => "font_tab",
            Self::Theme => "theme_tab",
            Self::Core => "core_tab",
            Self::Build => "commands_tab",
            Self::Terminal => "terminal_tab",
            Self::Keys => "keys_tab",
            Self::Licenses => "licenses_tab",
        }
    }
}

pub(crate) struct Dialog {
    pub backdrop: Entity<ui::SettingsBackdrop>,
    pub draft: Preferences,
    pub selected: Result<core_tools::Tools, core_tools::Fault>,
    pub automatic: Result<core_tools::Tools, core_tools::Fault>,
    pub previous: Preferences,
    pub page: Page,
    pub revision: usize,
    pub fonts: Vec<String>,
    pub matches: Vec<usize>,
    pub font_scroll: UniformListScrollHandle,
    pub key_scroll: UniformListScrollHandle,
    pub licenses: licenses::Reader,
    pub search: Entity<gpui_kit::component::input::InputState>,
    pub build_inputs: [Entity<gpui_kit::component::input::TextareaState>; 3],
    pub build_scroll: ScrollHandle,
    pub deleting_profile: bool,
    pub profile_scroll: UniformListScrollHandle,
    pub build_profile: usize,
    pub build_panel: Option<commands::Panel>,
    pub preview_debug: bool,
    _edits: [Subscription; 3],
    pub spaces: Entity<SliderState>,
    pub tabs: Entity<SliderState>,
    _levels: [Subscription; 2],
    _input: Subscription,
    _keys: Subscription,
    pub focus: FocusHandle,
    pub switch_focus: FocusHandle,
    pub recording: bool,
    pub command: usize,
    pub error: Option<String>,
}

impl Dialog {
    // The non-editing set_value path suppresses change events and clears
    // history. Example insertion and Clear should be undoable edits.
    pub fn set_build_line(&mut self, index: usize, value: String, w: &mut Window, cx: &mut App) {
        if self.editing_command(cx) {
            return;
        }
        self.build_profile = index;
        let Some(item) = self.draft.native_commands.selected_mut() else {
            return;
        };
        item.lines[index] = value.clone();
        self.deleting_profile = false;
        self.error = None;
        self.revision = self.revision.wrapping_add(1);
        let input = &self.build_inputs[index];
        input.update(cx, |field, cx| field.replace_all(value, w, cx));
        input.focus_handle(cx).focus(w, cx);
    }

    pub fn sync_levels(&self, w: &mut Window, cx: &mut App) {
        for (slider, value) in [
            (&self.spaces, self.draft.space_opacity),
            (&self.tabs, self.draft.tab_opacity),
        ] {
            slider.update(cx, |s, cx| s.set_value(f32::from(value), w, cx));
        }
    }

    fn filter_fonts(&mut self, cx: &App) {
        let query = self.search.read(cx).value().to_lowercase();
        let query = query.trim();
        self.matches.clear();
        self.matches
            .extend(self.fonts.iter().enumerate().filter_map(|(index, name)| {
                (query.is_empty() || name.to_lowercase().contains(query)).then_some(index)
            }));
        self.font_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn selected_font(&self) -> Option<usize> {
        self.matches
            .iter()
            .position(|&i| self.fonts[i] == self.draft.family)
    }

    fn navigate_fonts(&mut self, key: &str) {
        if self.matches.is_empty() {
            return;
        }
        let current = self.selected_font();
        let index = match key {
            "up" => current.unwrap_or(0).saturating_sub(1),
            "down" => current.map_or(0, |i| (i + 1).min(self.matches.len() - 1)),
            _ => current.unwrap_or(0),
        };
        let family = self.fonts[self.matches[index]].clone();
        self.change(|p| p.family = family);
        self.font_scroll
            .scroll_to_item(index + 1, ScrollStrategy::Center);
    }

    pub fn select(&mut self, page: Page, window: &mut Window, cx: &mut App) {
        if page == Page::Font && self.fonts.is_empty() {
            self.fonts = window.text_system().all_font_names();
            self.fonts.retain(|name| {
                !name.starts_with(['@', '.'])
                    && !name.trim().is_empty()
                    && name.len() <= 256
                    && !name.chars().any(char::is_control)
            });
            self.fonts.sort_by_cached_key(|name| name.to_lowercase());
            self.fonts.dedup();
            self.filter_fonts(cx);
        }
        if page == Page::Font
            && let Some(index) = self.selected_font()
        {
            self.font_scroll
                .scroll_to_item(index + 1, ScrollStrategy::Center);
        }
        if page == Page::Keys {
            self.key_scroll
                .scroll_to_item(self.command, ScrollStrategy::Center);
        }
        self.page = page;
        self.recording = false;
        self.change(|_| {});
        if page == Page::Build {
            self.focus_commands(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub fn change(&mut self, f: impl FnOnce(&mut Preferences)) {
        self.previous = self.draft.clone();
        f(&mut self.draft);
        self.revision = self.revision.wrapping_add(1);
        self.error = None;
    }
}

impl Studio {
    pub(crate) fn shortcut_hint(&self, key: &str, cx: &App) -> String {
        format!("{}   {}", self.tr(key), self.prefs.display_key(key, cx))
    }

    fn opacity_slider(
        &self,
        tab: bool,
        cx: &mut Context<Self>,
    ) -> (Entity<SliderState>, Subscription) {
        let value = if tab {
            self.prefs.tab_opacity
        } else {
            self.prefs.space_opacity
        };
        let state = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(f32::from(value))
        });
        let sub = cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(level) = event
                && let Some(dialog) = &mut this.settings
            {
                let dest = if tab {
                    &mut dialog.draft.tab_opacity
                } else {
                    &mut dialog.draft.space_opacity
                };
                let value = level.start().round().clamp(0., 100.) as u8;
                if *dest != value {
                    *dest = value;
                    // A continuous drag should track the pointer without replaying the animation.
                    dialog.error = None;
                    cx.notify();
                }
            }
        });
        (state, sub)
    }

    pub(crate) fn open_settings(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::input::{InputState, TextareaState};
        if self.settings.is_some() || self.creation.is_some() || self.confirming {
            return;
        }
        self.end_fields(cx);
        self.dismiss_assistance();
        self.debug.inspector.prompt = None;
        self.debug.inspector.targets = None;
        self.debug.points_open = false;
        self.language_menu = false;
        let focus = cx.focus_handle();
        let search = cx.new(|cx| InputState::new(w, cx).placeholder(self.tr("font_search")));
        let input = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(dialog) = &mut this.settings
            {
                dialog.filter_fonts(cx);
                cx.notify();
            }
        });
        let handle = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let _ = handle.update(cx, |this, cx| {
                this.settings_key(&event.keystroke, window, cx)
            });
        });
        let current = self.prefs.native_commands.selected();
        let build_inputs = std::array::from_fn(|index| {
            let name = index == commands::NAME;
            let value = current
                .map(|item| {
                    if name {
                        item.name.clone()
                    } else {
                        item.lines[index].clone()
                    }
                })
                .unwrap_or_default();
            cx.new(|cx| {
                // Wrap the view, not the command passed to the compiler.
                // Enter still saves the dialog. Template validation rejects
                // pasted newlines and preserves the single-command contract.
                TextareaState::new(w, cx)
                    .rows(if name { 1 } else { 4 })
                    .soft_wrap(!name)
                    .placeholder(self.tr(if name {
                        "command_name"
                    } else {
                        "command_default"
                    }))
                    .default_value(value)
            })
        });
        let edits = std::array::from_fn(|index| {
            cx.subscribe(
                &build_inputs[index],
                move |this, field, event: &InputEvent, cx| {
                    let Some(d) = &mut this.settings else { return };
                    if matches!(event, InputEvent::Focus) {
                        if index != commands::NAME && d.build_profile != index {
                            d.build_profile = index;
                            d.revision = d.revision.wrapping_add(1);
                            cx.notify();
                        }
                    } else if matches!(event, InputEvent::Change) {
                        if let Some(item) = d.draft.native_commands.selected_mut() {
                            let value = field.read(cx).value().to_string();
                            if index == commands::NAME {
                                item.name = value;
                            } else {
                                item.lines[index] = value;
                            }
                        }
                        d.deleting_profile = false;
                        d.error = None;
                        cx.notify();
                    }
                },
            )
        });
        let automatic = core_tools::Tools::resolve(&self.app_dir, None);
        let selected = self
            .prefs
            .core
            .as_deref()
            .map(core_tools::Tools::selected)
            .unwrap_or_else(|| automatic.clone());
        let (spaces, space_change) = self.opacity_slider(false, cx);
        let (tabs, tab_change) = self.opacity_slider(true, cx);
        let owner = cx.weak_entity();
        let mut dialog = Dialog {
            backdrop: cx.new(|_| ui::SettingsBackdrop(owner)),
            spaces,
            tabs,
            _levels: [space_change, tab_change],
            draft: self.prefs.clone(),
            selected,
            automatic,
            previous: self.prefs.clone(),
            page,
            revision: 0,
            fonts: Vec::new(),
            matches: Vec::new(),
            font_scroll: UniformListScrollHandle::new(),
            key_scroll: UniformListScrollHandle::new(),
            licenses: licenses::Reader::default(),
            search,
            focus,
            switch_focus: cx.focus_handle().tab_stop(true),
            recording: false,
            command: 0,
            error: None,
            _keys: keys,
            _input: input,
            build_inputs,
            build_scroll: ScrollHandle::new(),
            build_profile: usize::from(self.debug.profile == project::Profile::Release),
            build_panel: current.is_none().then_some(commands::Panel::Preview),
            _edits: edits,
            deleting_profile: false,
            profile_scroll: UniformListScrollHandle::new(),
            preview_debug: false,
        };
        dialog.select(page, w, cx);
        self.settings = Some(dialog);
        cx.notify();
    }

    pub(crate) fn mutate_settings(&mut self, f: impl FnOnce(&mut Dialog), cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.settings {
            f(dialog);
            cx.notify();
        }
    }

    fn settings_key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings.as_mut() else {
            return;
        };
        let recording = dialog.recording;
        let editing = (dialog.page == Page::Build)
            .then(|| {
                dialog
                    .build_inputs
                    .iter()
                    .position(|input| input.focus_handle(cx).is_focused(w))
            })
            .flatten();
        // GPUI considers Tab without a key_char a possible IME keystroke.
        // Respect a real marked range, otherwise keep Tab for form navigation.
        if let Some(index) = editing
            && (dialog.build_inputs[index].read(cx).is_composing()
                || (!matches!(key.key.as_str(), "enter" | "tab") && key.is_ime_in_progress()))
        {
            return;
        }
        let searching = dialog.page == Page::Font && dialog.search.focus_handle(cx).is_focused(w);
        if searching
            && (dialog.search.read(cx).is_composing()
                || (key.key != "enter" && key.is_ime_in_progress()))
        {
            return;
        }
        let chord = key.unparse(cx.platform_info().os);
        if dialog.page == Page::Build {
            let named = dialog.draft.native_commands.selected().is_some();
            if named && matches!(chord.as_str(), "tab" | "shift-tab") {
                cx.stop_propagation();
                w.prevent_default();
                let index =
                    editing.map_or(0, |i| (i + if key.modifiers.shift { 2 } else { 1 }) % 3);
                if let Some(d) = &mut self.settings {
                    d.show_command_field(index, w, cx);
                    cx.notify();
                }
                return;
            }
            if matches!(chord.as_str(), "f1" | "f5") {
                cx.stop_propagation();
                w.prevent_default();
                self.mutate_settings(
                    |d| {
                        if chord == "f5" {
                            d.toggle_debug_preview();
                        } else {
                            d.toggle_command_panel(commands::Panel::Help);
                        }
                    },
                    cx,
                );
                return;
            }
            let change = match chord.as_str() {
                k if k == primary!("n") => {
                    Some(commands::Change::Add(native_command::Preset::Empty))
                }
                k if k == primary!("d") && named => Some(commands::Change::Duplicate),
                "ctrl-pageup" | "ctrl-pagedown" => {
                    let catalog = &dialog.draft.native_commands;
                    let count = catalog.entries.len() + 1;
                    let old = catalog
                        .entries
                        .iter()
                        .position(|p| Some(p.id) == catalog.active)
                        .map_or(0, |i| i + 1);
                    let index = (old + if chord == "ctrl-pageup" { count - 1 } else { 1 }) % count;
                    Some(commands::Change::Select(
                        index.checked_sub(1).map(|i| catalog.entries[i].id),
                    ))
                }
                _ => None,
            };
            if let Some(change) = change {
                cx.stop_propagation();
                w.prevent_default();
                self.change_profile(change, w, cx);
                return;
            }
        }
        if matches!(dialog.page, Page::Space | Page::Core)
            && matches!(chord.as_str(), "tab" | "shift-tab")
        {
            cx.stop_propagation();
            w.prevent_default();
            if dialog.focus.is_focused(w) || dialog.page == Page::Core {
                dialog.switch_focus.focus(w, cx);
            } else {
                if key.modifiers.shift {
                    w.focus_prev(cx);
                } else {
                    w.focus_next(cx);
                }
                if !dialog.focus.contains_focused(w, cx) {
                    dialog.switch_focus.focus(w, cx);
                }
            }
            return;
        }
        if dialog.switch_focus.is_focused(w) && chord == "space" {
            cx.stop_propagation();
            w.prevent_default();
            self.mutate_settings(
                |d| {
                    let page = d.page;
                    d.change(|p| match page {
                        Page::Space => p.whitespace = !p.whitespace,
                        Page::Core => p.assistance = !p.assistance,
                        _ => {}
                    })
                },
                cx,
            );
            return;
        }
        if dialog.page == Page::Space
            && matches!(
                chord.as_str(),
                "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
            )
        {
            return;
        }
        let switch_page = matches!(chord.as_str(), "ctrl-tab" | "ctrl-shift-tab");
        let find = dialog.page == Page::Font && chord == primary!("f");
        let navigate = searching && matches!(chord.as_str(), "up" | "down" | "enter");
        if (searching || (editing.is_some() && key.key != "enter"))
            && !switch_page
            && !find
            && !navigate
            && key.key != "escape"
            && !COMMANDS
                .iter()
                .any(|command| overlap(self.prefs.key(command.id), &chord))
        {
            return;
        }
        cx.stop_propagation();
        w.prevent_default();
        if dialog.page == Page::Licenses {
            if chord == primary!("c") {
                dialog.licenses.copy(cx);
                cx.notify();
                return;
            }
            if dialog.licenses.handle_key(&chord) {
                cx.notify();
                return;
            }
        }
        if dialog.page == Page::Terminal {
            let value = match chord.as_str() {
                "up" | "left" | "home" => Some(false),
                "down" | "right" | "end" => Some(true),
                "space" => Some(!dialog.draft.external_terminal),
                _ => None,
            };
            if let Some(value) = value {
                self.mutate_settings(|d| d.change(|p| p.external_terminal = value), cx);
                return;
            }
        }
        if dialog.page == Page::Keys && !recording {
            let last = COMMANDS.len() - 1;
            let selected = match chord.as_str() {
                "up" => Some(dialog.command.saturating_sub(1)),
                "down" => Some((dialog.command + 1).min(last)),
                "home" => Some(0),
                "end" => Some(last),
                "space" => Some(dialog.command),
                _ => None,
            };
            if let Some(index) = selected {
                self.mutate_settings(
                    |d| {
                        d.change(|_| {});
                        d.command = index;
                        d.recording = chord == "space";
                        d.key_scroll.scroll_to_item(index, ScrollStrategy::Center);
                    },
                    cx,
                );
                return;
            }
        }
        if switch_page && !recording {
            let page = dialog.page.adjacent(key.modifiers.shift);
            if let Some(dialog) = &mut self.settings {
                dialog.select(page, w, cx);
                cx.notify();
            }
            return;
        }
        if find {
            dialog.search.focus_handle(cx).focus(w, cx);
            return;
        }
        if navigate {
            if let Some(dialog) = &mut self.settings
                && !dialog.matches.is_empty()
            {
                dialog.navigate_fonts(&key.key);
                if key.key == "enter" {
                    dialog.focus.focus(w, cx);
                }
                cx.notify();
            }
            return;
        }
        if key.key == "escape" {
            if recording {
                self.mutate_settings(
                    |d| {
                        d.recording = false;
                        d.error = None;
                    },
                    cx,
                );
            } else {
                self.cancel_settings(w, cx);
            }
            return;
        }
        if recording {
            if !key.is_modifier_key() && !key.is_ime_in_progress() {
                let Some(value) = valid_key(&chord, cx) else {
                    let msg = self.tr("invalid_shortcut");
                    self.mutate_settings(|d| d.error = Some(msg), cx);
                    return;
                };
                self.assign_key(Some(value), cx);
            }
        } else if key.key == "enter" && !searching {
            self.save_settings(w, cx);
        }
    }

    pub(crate) fn assign_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings.as_ref() else {
            return;
        };
        let cmd = &COMMANDS[dialog.command];
        let value = key.as_deref().unwrap_or(cmd.default);
        if editor_reserved(value, cx) {
            let msg = self.tr("editor_shortcut");
            self.mutate_settings(|d| d.error = Some(msg), cx);
            return;
        }
        if let Some(found) = COMMANDS
            .iter()
            .find(|item| item.id != cmd.id && overlap(dialog.draft.key(item.id), value))
        {
            let conflict = self
                .tr("shortcut_conflict")
                .replace("{action}", &self.tr(found.id));
            self.mutate_settings(|d| d.error = Some(conflict), cx);
            return;
        }
        self.mutate_settings(
            |d| {
                d.change(|prefs| {
                    if value == cmd.default {
                        prefs.keys.remove(cmd.id);
                    } else {
                        prefs.keys.insert(cmd.id.to_owned(), value.to_owned());
                    }
                });
                d.recording = false;
            },
            cx,
        );
    }

    pub(crate) fn cancel_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.reveal_pending_frame(w, cx);
        if self.focus_input(w, cx) {
            cx.notify();
            return;
        }
        if let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) {
            tab.editor.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    pub(crate) fn save_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings.as_mut() else {
            return;
        };
        if dialog.recording || dialog.editing_command(cx) {
            return;
        }
        let commands = match dialog.command_values(w, cx) {
            Ok(profiles) => profiles,
            Err(key) => {
                let message = self.tr(key);
                self.mutate_settings(|d| d.error = Some(message), cx);
                return;
            }
        };
        let mut prefs = dialog.draft.clone();
        prefs.native_commands = commands;
        if prefs
            .save(&self.app_dir, &self.languages.current().code)
            .is_err()
        {
            let error = self.tr("save_settings");
            self.mutate_settings(|d| d.error = Some(error), cx);
            return;
        }
        self.apply_settings(prefs, w, cx);
        self.cancel_settings(w, cx);
    }

    pub(crate) fn apply_settings(
        &mut self,
        prefs: Preferences,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if prefs.keys != self.prefs.keys {
            prefs.install(cx);
        }
        if prefs.dark != self.prefs.dark
            || prefs.font_size != self.prefs.font_size
            || prefs.family != self.prefs.family
        {
            select_theme(&prefs, &self.default_font, cx);
        }
        for tab in &self.tabs {
            let original = tab.original.as_ref().map(|(state, _)| state);
            for editor in std::iter::once(&tab.editor).chain(original) {
                editor.update(cx, |editor, cx| {
                    if prefs.width != self.prefs.width || prefs.tabs != self.prefs.tabs {
                        editor.set_tab_size(prefs.tab_size(), cx);
                    }
                    if prefs.space_opacity != self.prefs.space_opacity
                        || prefs.tab_opacity != self.prefs.tab_opacity
                    {
                        prefs.apply_marks(editor, cx);
                    }
                    if prefs.whitespace != self.prefs.whitespace {
                        editor.set_show_whitespaces(prefs.whitespace, w, cx);
                    }
                });
            }
        }
        let refresh = self.prefs.assistance != prefs.assistance || self.prefs.core != prefs.core;
        self.prefs = prefs;
        if refresh {
            self.configure_analysis(cx);
        }
        cx.refresh_windows();
        cx.notify();
    }
}
