//! Personal build choices never write to a shared project or invalidate its
//! open editor buffer. Changing the saved manifest defaults resets the choice.
use super::{Details, Project, Target};
use crate::{Studio, settings};
use gpui_kit::Context;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

const KEY: &str = "projectProfiles";
const HISTORY: usize = 32;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Profile {
    #[default]
    Debug,
    Release,
}

impl Profile {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "debug" => Some(Self::Debug),
            "release" => Some(Self::Release),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Debug => "project_debug",
            Self::Release => "project_release",
        }
    }
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Native => "native",
        }
    }

    // Product names are identical in all languages. The compiler and
    // project files still consume the lowercase tokens returned by name().
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Vm => "VM",
            Self::Native => "Native",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "vm" => Some(Self::Vm),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Selection {
    pub target: Target,
    pub profile: Profile,
}

impl From<Target> for Selection {
    fn from(target: Target) -> Self {
        Self {
            target,
            ..Default::default()
        }
    }
}

impl Details {
    pub fn defaults(&self) -> Selection {
        Selection {
            target: self.target,
            profile: self.profile,
        }
    }

    // Mirrors the single-file compiler's private project build request.
    pub fn output_for(&self, selection: Selection) -> PathBuf {
        let mut dir = self.output.clone();
        if self.target != selection.target {
            dir.push(selection.target.name());
        }
        dir.push(selection.profile.name());
        dir
    }
}

fn project_id(file: &Path) -> String {
    let mut id = String::with_capacity(64);
    for byte in Sha256::digest(file.as_os_str().as_encoded_bytes()) {
        write!(id, "{byte:02x}").expect("writing to a string");
    }
    id
}

impl Project {
    pub fn defaults(&self) -> Option<Selection> {
        self.details.as_ref().map(Details::defaults)
    }

    pub fn selected(&self, app: &Path) -> Option<Selection> {
        let defaults = self.defaults()?;
        let data = settings::read(app);
        let id = project_id(&self.file);
        let read = || {
            let record = data[KEY].as_array()?.iter().find(|item| item["id"] == id)?;
            if record["defaultTarget"] != defaults.target.name()
                || record["defaultProfile"] != defaults.profile.name()
            {
                return None;
            }
            Some(Selection {
                target: Target::parse(record["target"].as_str()?)?,
                profile: Profile::parse(record["profile"].as_str()?)?,
            })
        };
        Some(read().unwrap_or(defaults))
    }

    fn remember(&self, app: &Path, mode: Selection) -> io::Result<()> {
        let Some(defaults) = self.defaults() else {
            return Ok(());
        };
        let id = project_id(&self.file);
        let mut data = settings::read_object(app)?;
        if data.get(KEY).is_none() {
            data[KEY] = json!([]);
        }
        let records = data[KEY].as_array_mut().ok_or(io::ErrorKind::InvalidData)?;
        records.retain(|item| item["id"] != id);
        if mode != defaults {
            records.insert(
                0,
                json!({
                    "id": id,
                    "target": mode.target.name(),
                    "profile": mode.profile.name(),
                    "defaultTarget": defaults.target.name(),
                    "defaultProfile": defaults.profile.name(),
                }),
            );
        }
        records.truncate(HISTORY);
        settings::write_object(app, &data)
    }
}

impl Studio {
    pub(crate) fn selection(&self) -> Selection {
        Selection {
            target: self.debug.target,
            profile: self.debug.profile,
        }
    }

    pub(crate) fn choose_mode(&mut self, mode: Selection, cx: &mut Context<Self>) {
        if mode == self.selection()
            || self.debug.active()
            || self.debug.status == "starting_host"
            || self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        self.debug.profile = mode.profile;
        self.debug.target = mode.target;
        self.refresh_title(cx);
        self.error = None;
        if let Some(project) = &self.project
            && project.remember(&self.app_dir, mode).is_err()
        {
            return self.fail(self.tr("profile_unsaved"), cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_names_are_independent_of_language_and_wire_format() {
        for (target, caption, token) in [
            (Target::Vm, "VM", "vm"),
            (Target::Native, "Native", "native"),
        ] {
            assert_eq!(target.display_name(), caption);
            assert_eq!(target.name(), token);
            assert_eq!(Target::parse(token), Some(target));
        }
    }

    #[test]
    fn selection_is_scoped_bounded_and_keeps_shared_files_intact() {
        let root = crate::files::test_folder("studio-profile");
        let make = |name: &str, target: Target| {
            let path = super::super::create::project(&root, name, target, false, "    ").unwrap();
            Project::open(path)
        };
        let first = make("App", Target::Vm);
        let second = make("Other", Target::Native);
        let original = std::fs::read(&first.file).unwrap();
        let mode = Selection {
            target: Target::Native,
            profile: Profile::Release,
        };
        let prefs = root.join(settings::SETTINGS);
        std::fs::write(&prefs, r#"{"unrelated":"ok","theme":"dark"}"#).unwrap();
        first.remember(&root, mode).unwrap();
        assert_eq!(
            Project::open(first.file.clone()).selected(&root),
            Some(mode)
        );
        assert_eq!(second.selected(&root), second.defaults());
        assert_eq!(std::fs::read(&first.file).unwrap(), original);
        assert_eq!(settings::read(&root)["unrelated"], "ok");
        assert_eq!(
            first.details.as_ref().unwrap().output_for(mode),
            root.join("App/build/native/release")
        );
        let mut edited = first.clone();
        edited.details.as_mut().unwrap().profile = Profile::Release;
        assert_eq!(edited.selected(&root), edited.defaults());
        first.remember(&root, first.defaults().unwrap()).unwrap();
        assert_eq!(first.selected(&root), first.defaults());
        let mut next = first.clone();
        for index in 0..HISTORY + 2 {
            next.file = root.join(format!("App{index}.litsproj"));
            next.remember(&root, mode).unwrap();
        }
        assert_eq!(
            settings::read(&root)[KEY].as_array().unwrap().len(),
            HISTORY
        );
        std::fs::write(&prefs, "invalid").unwrap();
        assert!(first.remember(&root, mode).is_err());
        assert_eq!(std::fs::read_to_string(&prefs).unwrap(), "invalid");
    }
}
