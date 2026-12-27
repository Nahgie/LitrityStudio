use super::*;
use crate::native_command::{Preset, Profiles, Template};

// Slots 0 and 1 match Debug and Release. The last field edits the
// independent name so Tab can traverse the three fields as one form.
pub(crate) const NAME: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Panel {
    Preview,
    Variables,
    Help,
}

// These are command syntax, not language-pack text. A translation can
// describe a placeholder but never change the token inserted in the editor.
pub(crate) const VARIABLES: [(&str, &str); 9] = [
    ("{output}", "command_var_output"),
    ("{source}", "command_var_source"),
    ("{include}", "command_var_include"),
    ("{runtime}", "command_var_runtime"),
    ("{work}", "command_var_work"),
    ("{project}", "command_var_project"),
    ("{projectDir}", "command_var_project_dir"),
    ("{profile}", "command_var_profile"),
    ("{debugger}", "command_var_debugger"),
];

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Select(Option<u32>),
    Add(Preset),
    Duplicate,
    Remove,
}

impl Dialog {
    pub fn show_command_field(&mut self, index: usize, w: &mut Window, cx: &mut App) {
        if self.editing_command(cx) {
            return;
        }
        if index != NAME && self.build_profile != index {
            self.build_profile = index;
            self.revision = self.revision.wrapping_add(1);
        }
        self.deleting_profile = false;
        self.build_scroll.set_offset(Default::default());
        if self.draft.native_commands.selected().is_some() {
            self.build_inputs[index].focus_handle(cx).focus(w, cx);
        }
    }

    pub fn toggle_command_panel(&mut self, panel: Panel) {
        self.deleting_profile = false;
        self.build_panel = (self.build_panel != Some(panel)).then_some(panel);
        // Resolve against the expanded layout, once. Manual scrolling and
        // editing must not keep snapping the view back to the bottom.
        if self.build_panel.is_some() {
            self.build_scroll.scroll_to_bottom();
        } else {
            self.build_scroll.set_offset(Default::default());
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn toggle_debug_preview(&mut self) {
        self.deleting_profile = false;
        self.build_panel = Some(Panel::Preview);
        self.build_scroll.scroll_to_bottom();
        self.preview_debug = !self.preview_debug;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn insert_variable(&mut self, index: usize, w: &mut Window, cx: &mut App) {
        if self.editing_command(cx) || self.draft.native_commands.selected().is_none() {
            return;
        }
        let token = VARIABLES[index].0;
        let input = &self.build_inputs[self.build_profile];
        // Replace the selection as a single undoable edit, preserving the
        // insertion point across focus changes and Unicode text.
        input.focus_handle(cx).focus(w, cx);
        input.update(cx, |field, cx| field.replace(token, w, cx));
        self.flush_profile(cx);
        self.deleting_profile = false;
        self.error = None;
    }

    pub fn editing_command(&self, cx: &App) -> bool {
        self.build_inputs
            .iter()
            .any(|field| field.read(cx).is_composing())
    }

    fn flush_profile(&mut self, cx: &App) {
        if let Some(item) = self.draft.native_commands.selected_mut() {
            for (line, field) in item.lines.iter_mut().zip(&self.build_inputs) {
                *line = field.read(cx).value().to_string();
            }
            item.name = self.build_inputs[NAME].read(cx).value().to_string();
        }
    }

    pub fn focus_commands(&self, w: &mut Window, cx: &mut App) {
        self.build_scroll.set_offset(Default::default());
        let index = self
            .draft
            .native_commands
            .entries
            .iter()
            .position(|p| Some(p.id) == self.draft.native_commands.active)
            .map_or(0, |i| i + 1);
        self.profile_scroll
            .scroll_to_item(index, ScrollStrategy::Center);
        if self.draft.native_commands.selected().is_some() {
            self.build_inputs[self.build_profile]
                .focus_handle(cx)
                .focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
    }

    fn replace_profile(&mut self, w: &mut Window, cx: &mut App) {
        let selected = self.draft.native_commands.selected();
        if selected.is_none() {
            self.build_panel = Some(Panel::Preview);
        }
        for (i, field) in self.build_inputs.iter().enumerate() {
            let value = selected
                .map(|entry| {
                    if i == NAME {
                        entry.name.clone()
                    } else {
                        entry.lines[i].clone()
                    }
                })
                .unwrap_or_default();
            // Undo may edit this profile but must never restore another
            // profile's command into the currently selected tool.
            field.update(cx, |input, cx| input.set_value(value, w, cx));
        }
        self.error = None;
        self.deleting_profile = false;
        self.revision = self.revision.wrapping_add(1);
        self.focus_commands(w, cx);
    }

    pub fn edit_profile(
        &mut self,
        change: Change,
        blank: &str,
        w: &mut Window,
        cx: &mut App,
    ) -> Result<(), &'static str> {
        if self.editing_command(cx) {
            return Ok(());
        }
        self.flush_profile(cx);
        let profiles = &mut self.draft.native_commands;
        let was_automatic = profiles.active.is_none();
        let name_focus = match change {
            Change::Select(id) => {
                if profiles.active == id {
                    self.deleting_profile = false;
                    self.focus_commands(w, cx);
                    return Ok(());
                }
                if !profiles.activate(id) {
                    return Err("command_profiles_invalid");
                }
                false
            }
            Change::Add(preset) => {
                let base = if preset == Preset::Empty {
                    blank
                } else {
                    preset.name()
                };
                profiles.add(base, preset, preset.lines())?;
                preset == Preset::Empty
            }
            Change::Duplicate => {
                let Some(entry) = profiles.selected().cloned() else {
                    return Ok(());
                };
                if let Some(key) = profiles.name_error(entry.id, &entry.name) {
                    return Err(key);
                }
                profiles.add(&entry.name, entry.preset, entry.lines)?;
                true
            }
            Change::Remove => {
                if profiles.selected().is_none() {
                    return Ok(());
                }
                if !self.deleting_profile {
                    self.deleting_profile = true;
                    return Ok(());
                }
                profiles.remove_active();
                false
            }
        };
        if was_automatic {
            self.build_panel = None;
            self.preview_debug = false;
        }
        self.replace_profile(w, cx);
        if name_focus {
            self.build_inputs[NAME].focus_handle(cx).focus(w, cx);
        }
        Ok(())
    }

    pub fn command_values(
        &mut self,
        w: &mut Window,
        cx: &mut App,
    ) -> Result<Profiles, &'static str> {
        self.flush_profile(cx);
        let mut profiles = self.draft.native_commands.clone();
        // Check all saved rows, including ones edited before switching.
        // Restore the problematic row and focus the actual invalid field.
        for item in &profiles.entries {
            let error = profiles
                .name_error(item.id, &item.name)
                .map(|key| (NAME, key))
                .or_else(|| {
                    item.lines
                        .iter()
                        .enumerate()
                        .find_map(|(i, line)| Template::parse(line).err().map(|key| (i, key)))
                });
            if let Some((i, key)) = error {
                if self.draft.native_commands.active != Some(item.id) {
                    self.draft.native_commands.activate(Some(item.id));
                    self.replace_profile(w, cx);
                }
                if i != NAME {
                    self.build_profile = i;
                }
                self.select(Page::Build, w, cx);
                self.build_inputs[i].focus_handle(cx).focus(w, cx);
                return Err(key);
            }
        }
        for item in &mut profiles.entries {
            item.name = item.name.trim().to_owned();
            for line in &mut item.lines {
                *line = line.trim().to_owned();
            }
        }
        Ok(profiles)
    }
}

impl Studio {
    pub(crate) fn change_profile(
        &mut self,
        change: Change,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let blank = self.tr("command_custom");
        let Some(d) = &mut self.settings else { return };
        if let Err(key) = d.edit_profile(change, &blank, w, cx) {
            let msg = self.tr(key);
            self.mutate_settings(|d| d.error = Some(msg), cx);
        }
        cx.notify();
    }

    pub(crate) fn select_native_profile(&mut self, id: Option<u32>, cx: &mut Context<Self>) {
        if self.debug.active()
            || self.debug.status == "starting_host"
            || self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
            || self.debug.target != debugger::Target::Native
            || self.prefs.native_commands.active == id
        {
            return;
        }
        let mut profiles = self.prefs.native_commands.clone();
        if !profiles.activate(id) {
            return;
        }
        let update = || -> io::Result<()> {
            let mut data = read_object(&self.app_dir)?;
            let disk = Profiles::read(&data).map_err(|_| io::ErrorKind::InvalidData)?;
            // Do not replace edits made by another open Studio window.
            if disk.entries != profiles.entries {
                return Err(io::ErrorKind::InvalidData.into());
            }
            profiles
                .write(&mut data)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            write_object(&self.app_dir, &data)
        };
        if update().is_err() {
            return self.fail(self.tr("save_settings"), cx);
        }
        self.prefs.native_commands = profiles;
        self.error = None;
        cx.notify();
    }
}
