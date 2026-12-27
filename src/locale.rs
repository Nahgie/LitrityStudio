use std::{collections::BTreeMap, fs, path::Path, rc::Rc};

type Table = BTreeMap<String, String>;
const EN: &str = include_str!("../languages/en.json");
const KO: &str = include_str!("../languages/ko.json");

#[derive(Clone)]
pub struct Language {
    pub code: String,
    strings: Rc<Table>,
}

fn tags(text: &str) -> Vec<&str> {
    let mut result: Vec<_> = text
        .split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}').map(|(name, _)| name))
        .collect();
    result.sort_unstable();
    result
}

impl Language {
    fn parse(code: &str, data: &str, fallback: &Table) -> Option<Self> {
        if code.is_empty() || !code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return None;
        }
        let mut table: Table = serde_json::from_str(data.trim_start_matches('\u{feff}')).ok()?;
        if table.get("name")?.trim().is_empty() {
            return None;
        }
        for (key, english) in fallback {
            if table
                .get(key)
                .is_none_or(|s| s.trim().is_empty() || tags(s) != tags(english))
            {
                table.insert(key.clone(), english.clone());
            }
        }
        Some(Self {
            code: code.into(),
            strings: Rc::new(table),
        })
    }

    pub fn text(&self, key: &str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }
}

pub struct Languages {
    pub all: Vec<Language>,
    pub index: usize,
    pub invalid: Option<String>,
}

impl Languages {
    fn find(all: &[Language], code: &str) -> Option<usize> {
        let cleaned = code.replace('_', "-");
        let mut tag = cleaned.as_str();
        loop {
            if let Some(index) = all
                .iter()
                .position(|lang| lang.code.eq_ignore_ascii_case(tag))
            {
                return Some(index);
            }
            tag = tag.rsplit_once('-')?.0;
        }
    }

    pub fn load(dir: &Path) -> (Self, bool) {
        let english: Table = serde_json::from_str(EN).expect("invalid English dictionary");
        let mut all =
            vec![Language::parse("en", EN, &english).expect("invalid English dictionary")];
        let mut invalid = None;
        let path = dir.join("languages");
        if let Ok(entries) = fs::read_dir(path) {
            for file in entries.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|s| s != "json") {
                    continue;
                }
                let code = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                if code.eq_ignore_ascii_case("en") {
                    continue;
                }
                let parsed = file
                    .file_type()
                    .ok()
                    .filter(|t| t.is_file())
                    .and_then(|_| file.metadata().ok().filter(|m| m.len() <= 256 * 1024))
                    .and_then(|_| fs::read_to_string(&path).ok())
                    .and_then(|data| Language::parse(code, &data, &english));
                if let Some(language) = parsed {
                    all.push(language);
                } else {
                    invalid = Some(file.file_name().to_string_lossy().into_owned());
                }
            }
        }
        // A plain Cargo build includes the shipped JSON pack. An external
        // pack still wins on load and reload, without keeping two copies.
        if !all.iter().any(|lang| lang.code.eq_ignore_ascii_case("ko")) {
            all.push(Language::parse("ko", KO, &english).expect("invalid Korean dictionary"));
        }
        all[1..].sort_by(|a, b| a.code.cmp(&b.code));
        let settings = crate::settings::read(dir);
        let index = settings["language"]
            .as_str()
            .map(str::to_owned)
            .or_else(sys_locale::get_locale)
            .and_then(|code| Self::find(&all, &code))
            .unwrap_or(0);
        let dark = settings["theme"] != "light";
        (
            Self {
                all,
                index,
                invalid,
            },
            dark,
        )
    }

    pub fn current(&self) -> &Language {
        &self.all[self.index]
    }

    pub fn reload(&mut self, dir: &Path) {
        let (mut fresh, _) = Self::load(dir);
        fresh.index = Self::find(&fresh.all, &self.current().code).unwrap_or(0);
        *self = fresh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_languages_are_complete() {
        let en: Table = serde_json::from_str(EN).unwrap();
        let path = crate::test_crate().join("languages/ko.json");
        let ko: Table = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert!(en.keys().eq(ko.keys()));
        // No translation keys for the target names, even in custom packs.
        assert!(!en.contains_key("native_label") && !en.contains_key("vm_label"));
        for (key, text) in &en {
            assert!(!ko[key].trim().is_empty());
            assert_eq!(tags(text), tags(&ko[key]));
        }
    }

    #[test]
    fn external_pack_selection_and_fallback() {
        let (packs, _) = Languages::load(&crate::test_crate());
        let korean = Languages::find(&packs.all, "ko-KR").unwrap();
        assert_eq!(packs.all[korean].text("save"), "저장");
        assert_eq!(Languages::find(&packs.all, "en_US"), Some(0));
        assert_eq!(Languages::find(&packs.all, "xx-XX"), None);
        let (empty, _) = Languages::load(&crate::test_crate().join("src"));
        assert_eq!(empty.all.len(), 2);
        let ko = Languages::find(&empty.all, "ko-KR").unwrap();
        assert_eq!(empty.all[ko].text("save"), "저장");
    }

    #[test]
    fn external_korean_pack_takes_precedence_without_duplicates() {
        let dir = crate::files::test_folder("locale");
        fs::create_dir(dir.join("languages")).unwrap();
        let path = dir.join("languages/ko.json");
        fs::write(&path, r#"{"name":"한국어","save":"저장하기"}"#).unwrap();
        let (mut packs, _) = Languages::load(&dir);
        assert_eq!(packs.all.len(), 2);
        packs.index = Languages::find(&packs.all, "ko").unwrap();
        assert_eq!(packs.current().text("save"), "저장하기");
        fs::write(&path, "{").unwrap();
        packs.reload(&dir);
        assert_eq!(packs.current().text("save"), "저장");
        assert!(packs.invalid.is_some());
    }

    #[test]
    fn custom_languages_can_be_partial() {
        let en: Table = serde_json::from_str(EN).unwrap();
        let sample = r#"{"name":"Español","save":"Guardar","cancel":"", "confirm_file":"?"}"#;
        let lang = Language::parse("es", sample, &en).unwrap();
        assert_eq!(lang.text("save"), "Guardar");
        assert_eq!(lang.text("cancel"), "Cancel");
        assert_eq!(lang.text("confirm_file"), "Save changes to {file}?");
        assert!(Language::parse("xx", "{", &en).is_none());
        assert!(Language::parse("xx", "{}", &en).is_none());
    }
}
