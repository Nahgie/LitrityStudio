use super::*;
use crate::debugger::{Build, build_log};
use std::time::Instant;

#[derive(Default)]
pub(crate) struct BuildPane {
    pub job: Job,
    pub show: bool,
    pub automatic: bool,
    pub scroll: ScrollHandle,
    pub truncated: bool,
    pub started: Option<Instant>,
    bytes: Vec<u8>,
    pub text: SharedString,
    changed: bool,
}

impl BuildPane {
    pub fn append(&mut self, data: &[u8]) {
        let n = data
            .len()
            .min(build_log::LIMIT.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&data[..n]);
        self.truncated |= n < data.len();
        self.changed |= n > 0;
    }

    pub fn line(&mut self, message: &str) {
        if !self.bytes.is_empty() && !self.bytes.ends_with(b"\n") {
            self.append(b"\n");
        }
        self.append(message.as_bytes());
        if !message.ends_with('\n') {
            self.append(b"\n");
        }
    }

    fn finish(&mut self, status: &str) {
        // Preserve the final result even if verbose CMake output filled the pane.
        let mut end = build_log::LIMIT.saturating_sub(status.len() + 2);
        if self.bytes.len() > end {
            while end > 0 && self.bytes[end] & 0xc0 == 0x80 {
                end -= 1;
            }
            self.bytes.truncate(end);
            self.truncated = true;
        }
        self.line(status);
        self.flush();
    }

    // GPUI consumes scroll_to_bottom on the next layout. A breakpoint
    // narrows the console and rewraps paths even if no new text arrived.
    // Follow only when the previous layout was already at its end.
    pub fn scroll_for_layout(&self) -> &ScrollHandle {
        if self.scroll.offset().y <= -self.scroll.max_offset().y {
            self.scroll.scroll_to_bottom();
        }
        &self.scroll
    }

    pub fn flush(&mut self) {
        if !self.changed {
            return;
        }
        self.text = String::from_utf8_lossy(&self.bytes)
            .trim_end()
            .replace("\r\n", "\n")
            .into();
        self.changed = false;
    }
}

impl Studio {
    pub(crate) fn build_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ordinary_job(false, w, cx);
    }

    pub(crate) fn run_without_debugging(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ordinary_job(true, w, cx);
    }

    fn ordinary_job(&mut self, execute: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.debug.active()
            || self.debug.status == "starting_host"
            || self.settings.is_some()
            || self.creation.is_some()
            || self.debug.inspector.prompt.is_some()
            || self.confirming
        {
            return;
        }
        let Some(file) = self
            .project
            .as_ref()
            .map(|p| p.file.clone())
            .or_else(|| project::unique(&self.root))
            .or_else(|| {
                if execute && self.debug.target == Target::Vm {
                    debugger::project(&self.root, None)
                } else {
                    None
                }
            })
        else {
            return self.fail(
                self.tr(if execute {
                    "run_missing"
                } else {
                    "build_missing"
                }),
                cx,
            );
        };
        if !file
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && project::plain(&m))
        {
            return self.fail(self.tr("build_missing"), cx);
        }
        for tab in self.tabs.iter().filter(|t| t.is_source()) {
            if tab.dirty || tab.editor.read(cx).is_composing() {
                return self.fail(self.tr("build_dirty"), cx);
            }
            if !tab.doc.unchanged().unwrap_or(false) {
                return self.fail(self.tr("build_changed"), cx);
            }
            if tab.doc.needs_bom_removal() {
                return self.fail(
                    self.tr("save_without_bom")
                        .replace("{file}", &name(&tab.doc.path)),
                    cx,
                );
            }
        }
        if !core_tools::Tools::for_debug(&self.app_dir).is_ok_and(|tools| tools.single) {
            return self.fail(self.tr("build_tools"), cx);
        }
        let manifest = project::is_manifest(&file);
        let project = if manifest {
            let project = project::Project::open(file.clone());
            if self
                .project
                .as_ref()
                .is_none_or(|old| old.file != file || old.defaults() != project.defaults())
            {
                self.select_project(project.clone());
            } else {
                self.project = Some(project.clone());
            }
            if execute
                && project
                    .details
                    .as_ref()
                    .is_some_and(|info| info.entry.is_none())
            {
                return self.fail(self.tr("run_library"), cx);
            }
            project
        } else {
            project::Project {
                file: file.clone(),
                details: None,
            }
        };
        let client = match Client::build(self.app_dir.clone(), project, self.selection(), execute) {
            Ok(job) => job,
            Err(err) => return self.fail(err, cx),
        };
        self.dismiss_assistance();
        self.assist.panel = false;
        self.debug.inspector.targets = None;
        self.debug.inspector.pid = None;
        self.debug.client = Some(client);
        self.error = None;
        let job = if execute { Job::Run } else { Job::Build };
        if manifest {
            self.begin_build(&file, job);
            self.watch_job("build_running", w, cx);
        } else {
            self.debug.build = BuildPane {
                job,
                ..Default::default()
            };
            self.watch_job("starting", w, cx);
        }
    }

    pub(super) fn begin_build(&mut self, file: &Path, job: Job) {
        let mut pane = BuildPane {
            job,
            show: true,
            automatic: true,
            started: Some(Instant::now()),
            ..Default::default()
        };
        let mut label = self
            .tr(if job != Job::Debug {
                "build_start"
            } else {
                "build_debug"
            })
            .replace("{project}", &name(file));
        if self.project.is_some() {
            label.push_str(&format!(
                "  ·  {}  ·  {}",
                self.tr(self.debug.profile.label()),
                self.debug.target.display_name(),
            ));
        }
        pane.line(&label);
        if job == Job::Debug {
            pane.line(&self.tr("building_native"));
        }
        pane.flush();
        self.debug.build = pane;
    }

    pub(super) fn receive_build(&mut self, event: Build) {
        let text = match event {
            Build::Step(key) => self.tr(key),
            Build::Lines(lines) => lines,
            Build::Product(path) => self.tr("build_result").replace(
                "{file}",
                &debugger::source_path(&path).unwrap_or_else(|_| path.display().to_string()),
            ),
            Build::Truncated => {
                self.debug.build.truncated = true;
                return;
            }
        };
        self.debug.build.line(&text);
    }

    pub(super) fn finish_build(&mut self, key: &str) {
        let Some(start) = self.debug.build.started.take() else {
            return;
        };
        let text = self
            .tr(key)
            .replace("{ms}", &start.elapsed().as_millis().to_string())
            .replace("{code}", &self.debug.exit_code.unwrap_or(-1).to_string());
        self.debug.build.finish(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::{BuildPane, build_log};
    #[test]
    fn long_build_log_keeps_outcome_and_utf8_boundary() {
        let mut pane = BuildPane::default();
        pane.line(&"한글".repeat(build_log::LIMIT / 6 + 4));
        pane.finish("빌드 실패 · 3");
        assert!(pane.truncated && pane.bytes.len() <= build_log::LIMIT);
        assert!(pane.text.ends_with("빌드 실패 · 3"));
        assert!(!pane.text.contains('\u{fffd}'));
    }
}
