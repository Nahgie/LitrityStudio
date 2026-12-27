//! Personal compiler profiles. Stable numeric IDs keep a rename independent
//! of file paths. The absence of an active profile means the built-in tool.
use super::{PROFILES, Template};
use crate::project::Profile;
use serde_json::{Value, json};

const INVALID: &str = "command_profiles_invalid";
pub(crate) const MAX_PROFILES: usize = 32;
const NAME_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Preset {
    Msvc,
    Gcc,
    Clang,
    Empty,
}

impl Preset {
    pub const ALL: [Self; 4] = [Self::Msvc, Self::Gcc, Self::Clang, Self::Empty];

    pub fn name(self) -> &'static str {
        match self {
            Self::Msvc => "MSVC",
            Self::Gcc => "GCC",
            Self::Clang => "Clang",
            Self::Empty => "",
        }
    }

    pub fn driver(self) -> &'static str {
        match self {
            Self::Msvc => "cl",
            Self::Gcc => "g++",
            Self::Clang if cfg!(windows) => "clang-cl",
            Self::Clang => "clang++",
            Self::Empty if cfg!(windows) => "cl",
            Self::Empty => "c++",
        }
    }

    pub fn example(self, profile: Profile) -> String {
        let driver = self.driver();
        let debug = profile == Profile::Debug;
        if matches!(driver, "cl" | "clang-cl") {
            let flags = if debug { "/Od /Z7" } else { "/O2 /DNDEBUG" };
            let link = if debug {
                " /link /DEBUG /PDB:program.pdb"
            } else {
                ""
            };
            format!(
                "{driver} {flags} /nologo /std:c++latest /MT /EHsc /utf-8 /permissive- /fp:strict \
                 /D_ITERATOR_DEBUG_LEVEL=0 /D_MSVC_STL_HARDENING=1 \
                 /I{{include}} {{source}} {{runtime}} /Fe:{{output}}{link}"
            )
        } else {
            let flags = if debug { "-O0 -g" } else { "-O2 -DNDEBUG" };
            format!(
                "{driver} {flags} -std=c++23 -pthread -fno-fast-math -ffp-contract=off -frounding-math \
                 -I{{include}} {{source}} {{runtime}} -o {{output}}"
            )
        }
    }

    pub fn lines(self) -> [String; 2] {
        if self == Self::Empty {
            Default::default()
        } else {
            PROFILES.map(|profile| self.example(profile))
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CommandProfile {
    pub id: u32,
    pub name: String,
    pub preset: Preset,
    pub lines: [String; 2],
}

impl CommandProfile {
    pub fn line(&self, profile: Profile) -> &str {
        &self.lines[usize::from(profile == Profile::Release)]
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Profiles {
    pub active: Option<u32>,
    pub entries: Vec<CommandProfile>,
}

fn number(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok().filter(|n| *n != 0)
}

fn read_lines(item: &Value) -> Result<[String; 2], &'static str> {
    let mut lines = [String::new(), String::new()];
    for (profile, line) in PROFILES.into_iter().zip(&mut lines) {
        if let Some(value) = item.get(profile.name()) {
            *line = value.as_str().ok_or(INVALID)?.to_owned();
        }
    }
    Ok(lines)
}

impl Profiles {
    pub fn selected(&self) -> Option<&CommandProfile> {
        let id = self.active?;
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn selected_mut(&mut self) -> Option<&mut CommandProfile> {
        let id = self.active?;
        self.entries.iter_mut().find(|entry| entry.id == id)
    }

    pub fn activate(&mut self, id: Option<u32>) -> bool {
        if id.is_some_and(|n| !self.entries.iter().any(|entry| entry.id == n)) {
            return false;
        }
        self.active = id;
        true
    }

    pub fn remove_active(&mut self) {
        if let Some(id) = self.active.take() {
            self.entries.retain(|item| item.id != id);
        }
    }

    pub fn name_error(&self, id: u32, name: &str) -> Option<&'static str> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > NAME_LIMIT
            || name.chars().any(char::is_control)
        {
            return Some("command_name_invalid");
        }
        let key = name.to_lowercase();
        self.entries
            .iter()
            .any(|entry| entry.id != id && entry.name.trim().to_lowercase() == key)
            .then_some("command_name_duplicate")
    }

    pub fn add(
        &mut self,
        base: &str,
        preset: Preset,
        lines: [String; 2],
    ) -> Result<(), &'static str> {
        if self.entries.len() >= MAX_PROFILES {
            return Err("command_profile_limit");
        }
        let base = base.trim();
        let name = (1..=MAX_PROFILES + 1)
            .find_map(|n| {
                let suffix = if n == 1 {
                    String::new()
                } else {
                    format!(" {n}")
                };
                let short: String = base.chars().take(NAME_LIMIT - suffix.len()).collect();
                let name = format!("{}{suffix}", short.trim_end());
                self.name_error(0, &name).is_none().then_some(name)
            })
            .ok_or("command_name_invalid")?;
        // Never use a user-written path component for object files or PDBs.
        let id = (0..8)
            .filter_map(|_| getrandom::u32().ok())
            .find(|&id| id != 0 && self.entries.iter().all(|entry| entry.id != id))
            .ok_or("save_settings")?;
        self.entries.push(CommandProfile {
            id,
            name,
            preset,
            lines,
        });
        self.active = Some(id);
        Ok(())
    }

    pub fn read(data: &Value) -> Result<Self, &'static str> {
        let Some(raw) = data.get("nativeCommands") else {
            return Ok(Self::default());
        };
        if !raw.is_object() {
            return Err(INVALID);
        }
        let Some(list) = raw.get("profiles") else {
            if raw.get("active").is_some() || raw.get("version").is_some() {
                return Err(INVALID);
            }
            // The first preview stored just one Debug/Release pair. Keep
            // both strings intact, even if one side used automatic builds.
            let lines = read_lines(raw)?;
            if lines.iter().all(|s| s.trim().is_empty()) {
                return Ok(Self::default());
            }
            let command = lines.iter().find_map(|s| Template::parse(s).ok().flatten());
            let driver = command
                .as_ref()
                .and_then(|t| std::path::Path::new(&t.program).file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let preset = match driver.as_str() {
                "cl" => Preset::Msvc,
                "g++" | "gcc" => Preset::Gcc,
                "clang" | "clang++" | "clang-cl" => Preset::Clang,
                _ => Preset::Empty,
            };
            let name = if preset != Preset::Empty {
                preset.name().into()
            } else if driver.trim().is_empty() {
                "1".into()
            } else {
                driver
                    .chars()
                    .take(NAME_LIMIT)
                    .collect::<String>()
                    .trim()
                    .into()
            };
            return Ok(Self {
                active: Some(1),
                entries: vec![CommandProfile {
                    id: 1,
                    name,
                    lines,
                    preset,
                }],
            });
        };
        let list = list.as_array().ok_or(INVALID)?;
        if raw["version"] != 1 || list.len() > MAX_PROFILES || raw.get("active").is_none() {
            return Err(INVALID);
        }
        let mut profiles = Self::default();
        for item in list {
            let id = number(&item["id"]).ok_or(INVALID)?;
            let name = item["name"].as_str().ok_or(INVALID)?;
            if profiles.entries.iter().any(|entry| entry.id == id)
                || profiles.name_error(id, name).is_some()
            {
                return Err(INVALID);
            }
            let preset = Preset::ALL
                .into_iter()
                .find(|p| p.name() == item["preset"].as_str().unwrap_or_default())
                .ok_or(INVALID)?;
            profiles.entries.push(CommandProfile {
                id,
                name: name.to_owned(),
                preset,
                lines: read_lines(item)?,
            });
        }
        if !raw["active"].is_null()
            && !profiles.activate(Some(number(&raw["active"]).ok_or(INVALID)?))
        {
            return Err(INVALID);
        }
        Ok(profiles)
    }

    pub fn write(&self, data: &mut Value) -> Result<(), &'static str> {
        if self.entries.is_empty() && data.get("nativeCommands").is_none() {
            return Ok(());
        }
        // Keep unrelated keys, including settings from a newer editor.
        Self::read(data)?;
        if data.get("nativeCommands").is_none() {
            data["nativeCommands"] = json!({});
        }
        let values = data["nativeCommands"].as_object_mut().ok_or(INVALID)?;
        let previous = values.remove("profiles").unwrap_or_default();
        let rows = self
            .entries
            .iter()
            .map(|item| {
                let mut value = previous
                    .as_array()
                    .and_then(|all| all.iter().find(|p| number(&p["id"]) == Some(item.id)))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                value["id"] = json!(item.id);
                value["name"] = json!(item.name);
                value["preset"] = json!(item.preset.name());
                for profile in PROFILES {
                    value[profile.name()] = json!(item.line(profile));
                }
                value
            })
            .collect();
        values.remove("debug");
        values.remove("release");
        values.insert("version".into(), json!(1));
        values.insert("active".into(), json!(self.active));
        values.insert("profiles".into(), Value::Array(rows));
        Self::read(data).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_profiles_are_independent_and_legacy_commands_survive() {
        let old = json!({"other":42, "nativeCommands":{"future":"keep","debug":"cl /Fe:{output}"}});
        let mut profiles = Profiles::read(&old).unwrap();
        let original = profiles.selected().unwrap().clone();
        assert_eq!(original.name, "MSVC");
        assert_eq!(original.line(Profile::Release), "");
        let mut ids = vec![original.id];
        for preset in [Preset::Gcc, Preset::Clang] {
            profiles.add(preset.name(), preset, preset.lines()).unwrap();
            let active = profiles.selected().unwrap();
            assert!(!ids.contains(&active.id));
            ids.push(active.id);
            for profile in PROFILES {
                let template = Template::parse(active.line(profile)).unwrap().unwrap();
                assert_eq!(template.program, preset.driver());
            }
        }
        let mut data = old;
        profiles.write(&mut data).unwrap();
        assert_eq!(data["other"], 42);
        assert_eq!(data["nativeCommands"]["future"], "keep");
        assert!(data["nativeCommands"].get("debug").is_none());
        data["nativeCommands"]["profiles"][0]["future"] = json!("keep");
        let mut stored = Profiles::read(&data).unwrap();
        assert_eq!(stored, profiles);
        assert!(stored.activate(Some(ids[1])));
        stored.selected_mut().unwrap().name = "리눅스 GCC".into();
        assert!(stored.activate(Some(ids[0])));
        assert_eq!(stored.selected(), Some(&original));
        assert!(!stored.activate(Some(0)));
        assert_eq!(stored.active, Some(original.id));
        assert!(stored.activate(None));
        stored.write(&mut data).unwrap();
        assert_eq!(data["nativeCommands"]["profiles"][0]["future"], "keep");
        let next = Profiles::read(&data).unwrap();
        assert!(next.selected().is_none());
        assert_eq!(next.entries[1].name, "리눅스 GCC");
        assert_eq!(next.entries.len(), 3);
    }

    #[test]
    fn name_limits_copies_and_invalid_selections() {
        let mut profiles = Profiles::default();
        let long = "가".repeat(NAME_LIMIT);
        for index in 0..MAX_PROFILES {
            profiles
                .add(&long, Preset::Gcc, Preset::Gcc.lines())
                .unwrap();
            let selected = profiles.selected().unwrap();
            assert_eq!(selected.name.chars().count(), NAME_LIMIT);
            let id = selected.id;
            assert!(profiles.name_error(id, " ").is_some());
            assert!(profiles.name_error(id, "a\nb").is_some());
            assert!(
                profiles
                    .name_error(id, &"a".repeat(NAME_LIMIT + 1))
                    .is_some()
            );
            if index > 0 {
                assert!(profiles.name_error(id, &long).is_some());
            }
        }
        assert!(
            profiles
                .add("extra", Preset::Empty, Default::default())
                .is_err()
        );
        profiles.remove_active();
        assert!(profiles.selected().is_none());
        assert_eq!(profiles.entries.len(), MAX_PROFILES - 1);
        profiles
            .add("Clang", Preset::Clang, Preset::Clang.lines())
            .unwrap();
        assert!(profiles.name_error(0, " clang ").is_some());
        let mut data = json!({});
        profiles.write(&mut data).unwrap();
        for (key, value) in [
            ("version", json!(2)),
            ("active", json!(0)),
            ("active", json!("x")),
            ("profiles", json!({})),
        ] {
            let mut invalid = data.clone();
            invalid["nativeCommands"][key] = value;
            assert!(Profiles::read(&invalid).is_err());
            let untouched = invalid.clone();
            assert!(profiles.write(&mut invalid).is_err());
            assert_eq!(invalid, untouched);
        }
        data["nativeCommands"]["profiles"][0]["id"] = json!(profiles.entries[1].id);
        assert!(Profiles::read(&data).is_err());
    }
}
