//! The source editor and each invocation own separate GPUI input contexts.
//! Do not create a line editor for builds or for a debuggee that never reads.
use super::*;
use crate::terminal::{Bridge, Notice};
use gpui_kit::component::input::InputState;
use std::io;

pub(crate) struct Entry {
    pub field: Entity<InputState>,
    _events: Subscription,
}

#[derive(Default)]
pub(crate) struct Console {
    pub entry: Option<Entry>,
    pub scroll: ScrollHandle,
    pub bridge: Option<Bridge>,
    pub notice: Option<&'static str>,
    pub closed: bool,
    pub waiting: bool,
    pub external: bool,
    pub(super) pending: Option<Option<String>>,
}

impl Console {
    pub fn scroll_for_layout(&self) -> &ScrollHandle {
        if self.scroll.offset().y <= -self.scroll.max_offset().y {
            self.scroll.scroll_to_bottom();
        }
        &self.scroll
    }
}

impl Studio {
    pub(super) fn start_console(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let update = self.debug.debugging()
            && self
                .debug
                .client
                .as_ref()
                .is_some_and(Client::needs_input_update);
        if self.debug.console.external {
            let key = if cfg!(windows) {
                "Ctrl+Z ↵"
            } else {
                "Ctrl+D"
            };
            match Bridge::launch(
                if update {
                    self.tr("input_update")
                } else {
                    self.tr("terminal_introduction").replace("{key}", key)
                },
                self.tr("input_limit"),
            ) {
                Ok(bridge) => {
                    self.debug.console.bridge = Some(bridge);
                    self.debug.console.notice = Some("terminal_opening");
                }
                Err(_) => {
                    self.debug.console.notice = Some("terminal_fallback");
                    self.debug.console.external = false;
                }
            }
        }
        if update && self.debug.console.bridge.is_none() {
            self.debug.console.notice = Some("input_update");
        }
        if self.debug.build.job == Job::Run {
            self.request_input(w, cx);
        }
    }

    pub(super) fn request_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.debug.console.waiting = true;
        if let Some(bridge) = &self.debug.console.bridge {
            bridge.read_line();
        } else {
            self.open_input(w, cx);
        }
    }

    fn open_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.debug.console.entry.is_some() || self.debug.console.closed {
            return;
        }
        self.debug.panel = true;
        self.assist.panel = false;
        if self.debug.build.automatic || self.debug.debugging() {
            self.debug.build.show = false;
        }
        let placeholder = self.tr("input_prompt");
        let field = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder));
        let events = cx.subscribe_in(&field, w, |this, field, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !field.read(cx).is_composing() {
                this.send_input(false, w, cx);
            }
        });
        self.debug.console.entry = Some(Entry {
            field,
            _events: events,
        });
        self.focus_input(w, cx);
        cx.notify();
    }

    pub(crate) fn focus_input(&self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(entry) = &self.debug.console.entry
            && self.debug.panel
            && !self.debug.build.show
            && self.settings.is_none()
            && self.creation.is_none()
            && !self.confirming
            && self.debug.inspector.prompt.is_none()
            && !self
                .current
                .and_then(|i| self.tabs.get(i))
                .is_some_and(|tab| {
                    tab.editor.read(cx).is_composing()
                        || (tab.dirty && tab.editor.focus_handle(cx).is_focused(w))
                })
        {
            entry.field.focus_handle(cx).focus(w, cx);
            return true;
        }
        false
    }

    fn drop_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.debug.console.entry.take()
            && entry.field.focus_handle(cx).is_focused(w)
        {
            if let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) {
                tab.editor.focus_handle(cx).focus(w, cx);
            } else {
                self.focus.focus(w, cx);
            }
        }
    }

    pub(crate) fn send_input(&mut self, eof: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some()
            || self.creation.is_some()
            || self.confirming
            || self.debug.inspector.prompt.is_some()
        {
            return;
        }
        let Some(entry) = &self.debug.console.entry else {
            return;
        };
        if entry.field.read(cx).is_composing() {
            return;
        }
        let line = (!eof).then(|| entry.field.read(cx).value().to_string());
        if let Err(error) = self.submit_line(line.as_deref(), w, cx) {
            let key = match error.kind() {
                io::ErrorKind::InvalidInput => "input_limit",
                io::ErrorKind::WouldBlock => "input_busy",
                _ => "input_closed",
            };
            self.fail(self.tr(key), cx);
        }
    }

    fn submit_line(
        &mut self,
        line: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        if !self.debug.console.waiting || self.debug.paused() || self.debug.console.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.debug
            .client
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .submit(line)?;
        self.error = None;
        if let Some(text) = line {
            self.append_output(text.as_bytes());
            self.append_output(b"\n");
            self.debug.console.scroll.scroll_to_bottom();
        } else {
            self.debug.console.closed = true;
        }
        self.debug.console.waiting = !self.debug.debugging() && line.is_some();
        if !self.debug.console.waiting {
            self.drop_input(w, cx);
        } else if let Some(entry) = &self.debug.console.entry {
            entry
                .field
                .update(cx, |editor, cx| editor.set_value("", w, cx));
            entry.field.focus_handle(cx).focus(w, cx);
        } else if let Some(bridge) = &self.debug.console.bridge {
            bridge.read_line();
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn append_output(&mut self, bytes: &[u8]) {
        self.debug.truncated |= debugger::output::append(&mut self.debug.output, bytes);
    }

    pub(super) fn receive_terminal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.debug.console.pending.is_none()
            && let Some(bridge) = &self.debug.console.bridge
        {
            match bridge.next() {
                Some(Notice::Ready) => {
                    self.debug.console.notice = Some("terminal_running");
                    cx.notify();
                }
                Some(Notice::Line(line)) => self.debug.console.pending = Some(line),
                Some(Notice::Closed) => {
                    let ready = self.debug.console.notice == Some("terminal_running");
                    self.debug.console.bridge.take();
                    self.debug.console.external = false;
                    self.debug.console.notice = Some(if ready {
                        "terminal_return"
                    } else {
                        "terminal_fallback"
                    });
                    if self.debug.console.waiting {
                        self.open_input(w, cx);
                    }
                    cx.notify();
                }
                None => {}
            }
        }
        if let Some(line) = self.debug.console.pending.take()
            && let Err(error) = self.submit_line(line.as_deref(), w, cx)
            && error.kind() == io::ErrorKind::WouldBlock
        {
            self.debug.console.pending = Some(line);
        }
    }

    pub(super) fn finish_console(
        &mut self,
        code: Option<i32>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(bridge) = self.debug.console.bridge.take() {
            if let Some(code) = code {
                bridge.finish(self.tr("terminal_end").replace("{code}", &code.to_string()));
            }
            self.debug.console.notice = None;
        }
        self.debug.console.waiting = false;
        self.debug.console.pending = None;
        self.drop_input(w, cx);
    }
}
