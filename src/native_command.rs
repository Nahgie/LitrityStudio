//! Native tool templates belong to personal preferences. Tokenize before
//! substituting paths so quotes or metacharacters in project names stay data.
use crate::project::Profile;
use std::path::Path;

pub(crate) const PROFILES: [Profile; 2] = [Profile::Debug, Profile::Release];

mod profiles;
pub(crate) use profiles::{Preset, Profiles};

#[derive(Debug)]
pub(crate) struct Template {
    pub program: String,
    args: Vec<String>,
}

pub(crate) struct Values<'a> {
    pub source: &'a str,
    pub include: &'a str,
    pub runtime: &'a str,
    pub output: &'a str,
    pub project: &'a str,
    pub project_dir: &'a str,
    pub work: &'a str,
    pub profile: Profile,
    pub debugger: bool,
}

impl Values<'_> {
    fn value(&self, name: &str) -> Option<&str> {
        Some(match name {
            "source" => self.source,
            "include" => self.include,
            "runtime" => self.runtime,
            "output" => self.output,
            "project" => self.project,
            "projectDir" => self.project_dir,
            "work" => self.work,
            "profile" => self.profile.name(),
            "debugger" => {
                if self.debugger {
                    "1"
                } else {
                    "0"
                }
            }
            _ => return None,
        })
    }
}

type ErrorKey = &'static str;
const INVALID: ErrorKey = "command_invalid";
const UNKNOWN: ErrorKey = "command_placeholder";

fn split(line: &str) -> Result<Vec<String>, ErrorKey> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    let mut arg = String::new();
    let mut quoted = None;
    let mut active = false;
    while let Some(c) = chars.next() {
        if c.is_control() && c != '\t' {
            return Err(INVALID);
        }
        if let Some(end) = quoted {
            if c == end {
                quoted = None;
            } else if c == '\\' && end == '"' && chars.peek() == Some(&'"') {
                chars.next();
                arg.push('"');
            } else {
                arg.push(c);
            }
        } else if c.is_whitespace() {
            if active {
                words.push(std::mem::take(&mut arg));
                active = false;
            }
        } else {
            active = true;
            match c {
                '"' | '\'' => quoted = Some(c),
                '|' | '&' | ';' | '<' | '>' => return Err("command_shell"),
                _ => arg.push(c),
            }
        }
    }
    if quoted.is_some() {
        return Err("command_quote");
    }
    if active {
        words.push(arg);
    }
    Ok(words)
}

// Double braces denote literal braces. Never recursively expand a value.
fn substitute<'a>(
    mut rest: &str,
    mut lookup: impl FnMut(&str) -> Option<&'a str>,
) -> Result<String, ErrorKey> {
    let mut result = String::new();
    while let Some(i) = rest.find(['{', '}']) {
        result.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            result.push_str(&rest[..1]);
            rest = &rest[2..];
        } else {
            let (key, tail) = rest
                .strip_prefix('{')
                .and_then(|s| s.split_once('}'))
                .ok_or(UNKNOWN)?;
            result.push_str(lookup(key).ok_or(UNKNOWN)?);
            rest = tail;
        }
    }
    result.push_str(rest);
    Ok(result)
}

impl Template {
    pub fn parse(line: &str) -> Result<Option<Self>, ErrorKey> {
        if line.len() > 8192 {
            return Err("command_long");
        }
        let mut tokens = split(line)?.into_iter();
        let Some(program) = tokens.next() else {
            return Ok(None);
        };
        let path = Path::new(&program);
        if program.trim().is_empty()
            || program.contains(['{', '}'])
            || (!path.is_absolute() && path.file_name() != Some(path.as_os_str()))
        {
            return Err("command_tool");
        }
        let args: Vec<_> = tokens.collect();
        let mut output = false;
        let sample = example_values(Profile::Debug, false);
        for arg in &args {
            substitute(arg, |key| {
                output |= key == "output";
                sample.value(key).map(|_| "")
            })?;
        }
        if !output {
            return Err("command_output");
        }
        Ok(Some(Self { program, args }))
    }

    pub fn expand(&self, values: &Values<'_>) -> Result<Vec<String>, ErrorKey> {
        self.args
            .iter()
            .map(|arg| substitute(arg, |key| values.value(key)))
            .collect()
    }
}

#[cfg(test)]
pub(crate) fn example(profile: Profile) -> String {
    Preset::Empty.example(profile)
}

pub(crate) fn example_values(profile: Profile, debugger: bool) -> Values<'static> {
    Values {
        source: match (debugger, profile) {
            (false, Profile::Debug) => ".../build/native/debug/cpp-…/program.cpp",
            (false, Profile::Release) => ".../build/native/release/cpp-…/program.cpp",
            (true, Profile::Debug) => ".../.native/debug/cpp-…/program.cpp",
            (true, Profile::Release) => ".../.native/release/cpp-…/program.cpp",
        },
        include: ".../sdk-…",
        runtime: if cfg!(windows) {
            ".../litrity-studio-runtime.lib"
        } else {
            ".../liblitrity-studio-runtime.a"
        },
        output: if cfg!(windows) {
            ".../studio-build/…/app.exe"
        } else {
            ".../studio-build/…/app"
        },
        project: ".../My Project/main.litsproj",
        project_dir: ".../My Project",
        work: ".../studio-build/…",
        profile,
        debugger,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_expanded_once_after_tokenization() {
        let line = r#"mycc -I"{include}" '{source}' "" /Fe:{output} {runtime} --at={projectDir} {profile} {debugger} '{{x}}' "a\"b""#;
        let template = Template::parse(line).unwrap().unwrap();
        assert_eq!(template.program, "mycc");
        let mut inputs = example_values(Profile::Release, true);
        inputs.source = "A {output} · 한글 ; & ' | \" $HOME";
        inputs.include = r"C:\경로 A\build";
        inputs.output = "result path";
        assert_eq!(
            template.expand(&inputs).unwrap(),
            [
                r"-IC:\경로 A\build",
                inputs.source,
                "",
                "/Fe:result path",
                inputs.runtime,
                "--at=.../My Project",
                "release",
                "1",
                "{x}",
                "a\"b",
            ]
        );
    }

    #[test]
    fn rejects_ambiguous_commands_and_accepts_both_examples() {
        assert!(Template::parse("\t  ").unwrap().is_none());
        for line in [
            "\"\" {output}",
            "tool 'a {output}",
            "{project} {output}",
            "tool {{output}}",
            "./cc {output}",
            "tool {mistake} {output}",
            "cc {output} && x",
            "cc {output} > log",
            "cc {output}\nnext",
            "cc {output}\0",
            "cc {output}}",
            "cc {source}",
        ] {
            assert!(Template::parse(line).is_err(), "{line:?}");
        }
        assert!(Template::parse(&"x".repeat(8193)).is_err());
        assert_eq!(
            split(r#""C:\기타 도구\custom.exe" -I"폴더 A" {output}"#).unwrap(),
            [r"C:\기타 도구\custom.exe", "-I폴더 A", "{output}"]
        );
        for profile in PROFILES {
            let template = Template::parse(&example(profile)).unwrap().unwrap();
            let args = template.expand(&example_values(profile, false)).unwrap();
            assert!(args.iter().all(|s| !s.contains(['{', '}'])));
            let debug = template.expand(&example_values(profile, true)).unwrap();
            assert_ne!(args, debug);
            assert!(
                debug
                    .iter()
                    .any(|s| s.contains("/.native/") && s.contains(profile.name()))
            );
        }
    }
}
