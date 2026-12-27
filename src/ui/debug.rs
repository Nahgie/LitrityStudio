use super::*;
use crate::debug_ui::Edit;
use crate::debugger::{Action, Job, Target};
use gpui_kit::base::A11yDisabledExt;

impl Studio {
    pub(super) fn breakpoints_panel(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let editable = !self.debug.active() || self.debug.paused();
        div()
            .id("breakpoints")
            .absolute()
            .left(px(85.))
            .bottom(px(31.))
            .w(px(380.))
            .max_h(px(300.))
            .overflow_y_scroll()
            .bg(p.panel)
            .border_1()
            .border_color(p.line)
            .rounded(px(8.))
            .shadow_lg()
            .occlude()
            .p(px(5.))
            .child(
                row()
                    .p(px(8.))
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .child(div().flex_1().truncate().child(self.tr("breakpoints")))
                    .when(editable, |s| {
                        s.child(
                            div()
                                .id("clear-points")
                                .text_color(p.accent)
                                .cursor_pointer()
                                .hover(move |s| s.text_color(p.text))
                                .child(self.tr("clear_points"))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_breakpoints(cx))),
                        )
                    }),
            )
            .children(self.debug.points().into_iter().enumerate().map(
                |(ix, ((path, line), condition))| {
                    let edit_path = path.clone();
                    let edit_hint = self.shortcut_hint("condition", cx);
                    let relative = path.strip_prefix(&self.root).unwrap_or(&path);
                    let location = format!("{} · {}  {}", relative.display(), line, condition);
                    row()
                        .id(("point", ix))
                        .h(px(30.))
                        .gap(px(8.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hovered))
                        .tooltip(move |w, cx| Tooltip::new(location.clone()).build(w, cx))
                        .child(icon(
                            icons::CircleDot,
                            13.,
                            if condition.is_empty() {
                                p.stop
                            } else {
                                p.config
                            },
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(relative.to_string_lossy().into_owned()),
                        )
                        .child(div().text_color(p.muted).child(line.to_string()))
                        .when(!condition.is_empty(), |s| {
                            s.child(
                                div()
                                    .text_color(p.config)
                                    .max_w(px(134.))
                                    .truncate()
                                    .child(condition),
                            )
                        })
                        .when(editable, |s| {
                            s.child(
                                row()
                                    .id(("condition", ix))
                                    .size(px(24.))
                                    .justify_center()
                                    .rounded(px(4.))
                                    .hover(move |s| s.bg(p.selected))
                                    .child(icon(icons::Pencil, 13., p.accent))
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(edit_hint.clone()).build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        cx.stop_propagation();
                                        this.edit_expression(
                                            Edit::Condition(edit_path.clone(), line),
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.goto_breakpoint(&path, line, w, cx)
                        }))
                },
            ))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.debug.points_open = false;
                cx.notify();
            }))
    }

    pub(super) fn debug_controls(&self, p: Palette, compact: bool, cx: &mut Context<Self>) -> Div {
        let paused = self.debug.paused();
        let active = self.debug.active();
        if active && self.debug.build.job != Job::Debug {
            let running = self.debug.status == "plain_running";
            return row()
                .gap(px(8.))
                .flex_shrink_0()
                .when(!compact && self.project.is_some(), |s| {
                    s.child(self.active_mode(p))
                })
                .child(
                    row()
                        .gap(px(6.))
                        .px(px(9.))
                        .h(px(25.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.mode_edge)
                        .bg(p.mode)
                        .child(icon(
                            if running { icons::Play } else { icons::Hammer },
                            14.,
                            p.on_mode,
                        ))
                        .child(
                            div()
                                .max_w(px(170.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.on_mode)
                                .child(self.tr(if running {
                                    "plain_running"
                                } else {
                                    "build_running"
                                })),
                        ),
                )
                .child(
                    tool(
                        "stop-build",
                        icons::Square,
                        self.shortcut_hint("stop", cx),
                        false,
                        p,
                    )
                    .text_color(p.stop)
                    .on_click(cx.listener(|this, _, w, cx| this.stop_debug(w, cx))),
                );
        }
        let project = self.project.as_ref().is_some_and(|p| p.details.is_some());
        // Keep the hit targets still for the whole session. In particular, a
        // second Step click must never land on Stop while the child runs.
        let ready = !active || paused;
        let label = self.tr(if active { "continue" } else { "debug" });
        let hint = format!(
            "{}   {}",
            self.tr(if active { "continue" } else { "start_debug" }),
            self.prefs.display_key("start_debug", cx)
        );
        let run = row()
            .id("debug-run")
            .role(Role::Button)
            .aria_label(hint.clone())
            .gap(px(6.))
            .px(px(10.))
            .h(px(27.))
            .rounded(px(6.))
            .bg(if active { p.accent } else { p.mode })
            .text_color(if active { p.on_accent } else { p.on_mode })
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(ready, |s| {
                s.cursor_pointer().hover(|s| s.opacity(0.87)).on_click(
                    cx.listener(|this, _, w, cx| this.debug_action(Action::Continue, w, cx)),
                )
            })
            .when(!ready, |s| s.bg(p.hovered).text_color(p.muted))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .child(icon(
                if active { icons::Play } else { icons::BugPlay },
                14.,
                if !ready {
                    p.muted
                } else if active {
                    p.on_accent
                } else {
                    p.on_mode
                },
            ))
            .when(!compact, |s| {
                s.child(div().max_w(px(88.)).truncate().child(label))
            });
        let mut controls = row().gap(px(5.)).flex_shrink_0();
        if !active {
            if project {
                controls = controls
                    .child(self.mode_button(true, compact, cx))
                    .child(self.mode_button(false, compact, cx))
                    .when(self.debug.target == Target::Native, |s| {
                        s.child(self.native_profile_button(compact, cx))
                    })
                    .child(
                        tool(
                            "toolbar-build",
                            icons::Hammer,
                            self.shortcut_hint("build_project", cx),
                            false,
                            p,
                        )
                        .role(Role::Button)
                        .aria_label(self.tr("build_project"))
                        .on_click(cx.listener(|this, _, w, cx| this.build_project(w, cx))),
                    );
            } else {
                let targets = [
                    (Target::Vm, "backend_vm"),
                    (Target::Native, "backend_native"),
                ];
                let selector = row()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(7.))
                    .bg(p.hovered)
                    .children(targets.into_iter().map(|(target, key)| {
                        let label = target.display_name();
                        let selected = target == self.debug.target;
                        let hint = self.tr(key);
                        choice(row().id(key), selected, p)
                            .aria_label(label)
                            .h(px(23.))
                            .px(px(6.))
                            .gap(px(3.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .when(!active && !selected, |b| {
                                b.cursor_pointer().hover(move |s| s.text_color(p.text))
                            })
                            .child(div().max_w(px(88.)).truncate().child(label))
                            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.debug.active() {
                                    this.choose_mode(target.into(), cx);
                                }
                            }))
                            .a11y_disabled(active)
                    }));
                controls = controls
                    .child(selector)
                    .when(self.debug.target == Target::Native, |s| {
                        s.child(self.native_profile_button(compact, cx))
                    });
            }
            controls = controls.child(self.run_button(compact, p, cx));
        } else if !compact {
            controls = controls.child(self.active_mode(p));
        }
        controls = controls.child(run);
        if !active {
            controls = controls.child(
                tool(
                    "attach-menu",
                    icons::Plug,
                    self.shortcut_hint("attach", cx),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| this.process_menu(cx))),
            );
        } else {
            let running = self.debug.status == "running";
            controls = controls.child(
                tool_button(
                    "pause",
                    icons::Pause,
                    self.shortcut_hint("pause", cx),
                    false,
                    running,
                    p,
                )
                .when(running, |s| {
                    s.on_click(cx.listener(|this, _, _, cx| this.pause_debug(cx)))
                }),
            );
            if self.debug.inspector.pid.is_some() {
                controls = controls.child(
                    tool("detach", icons::Unplug, self.tr("detach"), false, p)
                        .on_click(cx.listener(|this, _, w, cx| this.release_debug(w, cx))),
                );
            }
        }
        if active {
            for (glyph, action) in [
                (icons::StepForward, Action::Over),
                (icons::ArrowDownToLine, Action::Into),
                (icons::ArrowUpFromLine, Action::Out),
            ] {
                let hint = self.shortcut_hint(action.key(), cx);
                let step = tool_button(action.key(), glyph, hint, false, paused, p);
                controls = controls.child(step.when(paused, |b| {
                    b.on_click(cx.listener(move |this, _, w, cx| this.debug_action(action, w, cx)))
                }));
            }
            controls = controls.child(
                tool(
                    "stop",
                    icons::Square,
                    self.shortcut_hint("stop", cx),
                    false,
                    p,
                )
                .text_color(p.stop)
                .on_click(cx.listener(|this, _, w, cx| this.stop_debug(w, cx))),
            );
        }
        controls
    }

    fn input_row(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::input::Input;
        let entry = self.debug.console.entry.as_ref().unwrap();
        let hint = format!("{}    Ctrl+D", self.tr("input_eof"));
        row()
            .w_full()
            .h(px(44.))
            .flex_shrink_0()
            .px(px(10.))
            .gap(px(7.))
            .border_t_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(icon(icons::Terminal, 15., p.accent))
            .child(div().min_w_0().flex_1().child(Input::new(&entry.field)))
            .child(
                row()
                    .id("send-stdin")
                    .role(Role::Button)
                    .aria_label(self.tr("input_submit"))
                    .h(px(27.))
                    .px(px(9.))
                    .rounded(px(5.))
                    .gap(px(5.))
                    .cursor_pointer()
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.opacity(0.92))
                    .child(icon(icons::ArrowRight, 13., p.on_accent))
                    .child(self.tr("input_submit"))
                    .on_click(cx.listener(|this, _, w, cx| this.send_input(false, w, cx))),
            )
            .child(
                row()
                    .id("close-stdin")
                    .role(Role::Button)
                    .aria_label(self.tr("input_eof"))
                    .h(px(27.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(p.line)
                    .text_color(p.text)
                    .text_size(px(12.))
                    .hover(move |s| s.bg(p.hovered))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(self.tr("input_eof"))
                    .on_click(cx.listener(|this, _, w, cx| this.send_input(true, w, cx))),
            )
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.unparse(cx.platform_info().os) == "ctrl-d"
                    && !ev.keystroke.is_ime_in_progress()
                {
                    cx.stop_propagation();
                    w.prevent_default();
                    this.send_input(true, w, cx);
                }
            }))
    }

    pub(super) fn debug_panel(&self, p: Palette, height: f32, cx: &mut Context<Self>) -> Div {
        let stopped = self.debug.paused();
        let mut status = self
            .tr(self.debug.status)
            .replace("{code}", &self.debug.exit_code.unwrap_or(0).to_string());
        if self.debug.active() && !self.debug.paused() {
            if self.debug.console.closed {
                status.push_str(&format!("  ·  {}", self.tr("input_closed")));
            } else if self.debug.console.waiting && self.debug.debugging() {
                status = self.tr("input_waiting");
            }
        }
        if let Some(pid) = self.debug.inspector.pid {
            status = format!("{status}  ·  PID {pid}");
        }
        let head = |glyph: IconName, key: &str| {
            row()
                .h(px(32.))
                .gap(px(7.))
                .flex_shrink_0()
                .px(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .text_size(px(12.))
                .child(icon(glyph, 14., p.muted))
                .child(self.tr(key))
        };
        let column = || {
            div()
                .flex()
                .flex_col()
                .h_full()
                .min_w_0()
                .min_h_0()
                .border_r_1()
                .border_color(p.line)
                .overflow_hidden()
        };
        let mut panel = row()
            .h(px(height))
            .w_full()
            .flex_shrink_0()
            .bg(p.panel)
            .items_start()
            .border_t_1()
            .border_color(p.line)
            .text_size(px(13.));
        let frame = self.debug.frames.get(self.debug.selected);
        if frame.is_some()
            || (!self.debug.inspector.watches.is_empty() && self.debug.build.job == Job::Debug)
        {
            let locals = self.variables_panel(p, cx);
            panel = panel.child(column().w(relative(0.405)).child(locals));
        }
        if frame.is_some() {
            let stack = div()
                .id("frames")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(5.))
                .children(self.debug.frames.iter().enumerate().map(|(ix, frame)| {
                    let selected = self.debug.selected == ix;
                    let hint = format!(
                        "{}  {}:{}",
                        frame.function,
                        frame.path.display(),
                        frame.line
                    );
                    row()
                        .id(("frame", ix))
                        .gap(px(6.))
                        .h(px(28.))
                        .w_full()
                        .px(px(8.))
                        .cursor_pointer()
                        .rounded(px(5.))
                        .border_l_2()
                        .border_color(if selected { p.mode_edge } else { p.panel })
                        .when(selected, |s| {
                            s.bg(p.mode)
                                .text_color(p.on_mode)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!selected, |s| s.hover(move |s| s.bg(p.hovered)))
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .child(icon(
                            if ix == 0 {
                                icons::ArrowRight
                            } else {
                                icons::CornerDownRight
                            },
                            13.,
                            if selected {
                                p.on_mode
                            } else if ix == 0 {
                                p.accent
                            } else {
                                p.muted
                            },
                        ))
                        .child(div().flex_1().truncate().child(frame.function.clone()))
                        .child(
                            div()
                                .max_w(relative(0.54))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if selected { p.on_mode } else { p.muted })
                                .child(format!("{}:{}", name(&frame.path), frame.line)),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| this.select_frame(ix, w, cx)))
                }));
            panel = panel.child(
                column()
                    .w(relative(0.286))
                    .child(head(icons::Layers, "stack"))
                    .when(self.debug.inspector.threads.len() > 1, |s| {
                        s.child(self.threads_panel(p, cx))
                    })
                    .when(self.debug.inspector.limited, |s| {
                        s.child(
                            div()
                                .text_color(p.config)
                                .px(px(10.))
                                .child(self.tr("stack_limit")),
                        )
                    })
                    .child(stack),
            );
        }
        let build = &self.debug.build;
        let show_build = build.show;
        let terminal = &self.debug.console;
        let output: SharedString = if show_build {
            build.text.clone()
        } else if terminal.bridge.is_some() {
            SharedString::default()
        } else {
            String::from_utf8_lossy(&self.debug.output)
                .trim_end_matches(['\n', '\r'])
                .replace("\r\n", "\n")
                .into()
        };
        let status_color = if self.debug.exit_code.is_some_and(|value| value != 0)
            || matches!(self.debug.status, "failed" | "build_failed" | "build_exit")
        {
            p.stop
        } else if stopped {
            p.config
        } else {
            p.accent
        };
        let tabs = if !build.text.is_empty() {
            row()
                .ml(px(6.))
                .p(px(2.))
                .rounded(px(6.))
                .bg(p.hovered)
                .gap(px(2.))
                .children([(false, "output"), (true, "build_tab")].into_iter().map(
                    |(is_build, key)| {
                        choice(row().id(key), is_build == show_build, p)
                            .aria_label(self.tr(key))
                            .h(px(22.))
                            .px(px(5.))
                            .gap(px(3.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .child(self.tr(key))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.debug.build.show = is_build;
                                this.debug.build.automatic = false;
                                if !is_build {
                                    this.focus_input(w, cx);
                                }
                                cx.notify();
                            }))
                    },
                ))
        } else {
            head(icons::Terminal, "output")
        };
        let hint = status.clone();
        let header = row()
            .h(px(32.))
            .flex_shrink_0()
            .pr(px(6.))
            .gap(px(5.))
            .child(tabs)
            .child(
                div()
                    .id("console-status")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(status_color)
                    .text_size(px(12.))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(status),
            )
            .when(!output.is_empty(), |s| {
                let text = output.clone();
                s.child(
                    tool(
                        "copy-output",
                        icons::Copy,
                        self.tr(if show_build {
                            "build_copy"
                        } else {
                            "copy_output"
                        }),
                        false,
                        p,
                    )
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()))
                    }),
                )
            })
            .child(
                tool("close-output", icons::X, self.tr("close"), false, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.debug.panel = false;
                        cx.notify();
                    },
                )),
            );
        let console = div()
            .id(if show_build {
                "build-console"
            } else {
                "console"
            })
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(if show_build {
                build.scroll_for_layout()
            } else {
                terminal.scroll_for_layout()
            })
            .px(px(13.))
            .pb(px(8.))
            .line_height(px(20.))
            .font_family(Theme::global(cx).mono_font_family.clone())
            .when(!show_build, |s| {
                s.when_some(terminal.notice, |s, key| {
                    s.child(div().text_color(p.muted).child(self.tr(key)))
                })
            })
            .when(
                output.is_empty()
                    && (show_build || (terminal.notice.is_none() && terminal.entry.is_none())),
                |s| s.text_color(p.muted).child(self.tr("no_output")),
            )
            .when(
                !show_build && self.debug.truncated && terminal.bridge.is_none(),
                |s| s.child(div().text_color(p.muted).child(self.tr("output_history"))),
            )
            .when(!output.is_empty(), |s| s.child(output))
            .when(show_build && build.truncated, |s| {
                s.child(div().text_color(p.muted).child(self.tr("output_limit")))
            });
        panel.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .child(header)
                .child(console)
                .when(!show_build && terminal.entry.is_some(), |s| {
                    s.child(self.input_row(p, cx))
                }),
        )
    }
}
