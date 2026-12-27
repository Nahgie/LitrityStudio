use super::*;
use crate::native_command::{PROFILES, Preset, Template, example_values};
use crate::settings::commands::{Change, NAME, Panel, VARIABLES};
use gpui_kit::component::input::Textarea;

impl Studio {
    pub(super) fn profile_sidebar(
        &self,
        d: &Dialog,
        narrow: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let list = uniform_list(
            "build-profile-list",
            d.draft.native_commands.entries.len() + 1,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = &this.settings else {
                    return Vec::new();
                };
                let profiles = &d.draft.native_commands;
                range
                    .filter_map(|ix| {
                        let (id, name) = if ix == 0 {
                            (None, this.tr("command_automatic"))
                        } else {
                            let item = profiles.entries.get(ix - 1)?;
                            let mut name = if profiles.active == Some(item.id) {
                                d.build_inputs[NAME].read(cx).value().to_string()
                            } else {
                                item.name.clone()
                            };
                            if name.trim().is_empty() {
                                name = this.tr("command_name");
                            }
                            (Some(item.id), name)
                        };
                        let selected = profiles.active == id;
                        let title = name.clone();
                        Some(
                            row()
                                .id(("native-profile", ix))
                                .h(px(31.))
                                .w_full()
                                .px(px(8.))
                                .rounded(px(5.))
                                .gap(px(6.))
                                .role(Role::RadioButton)
                                .aria_label(name.clone())
                                .aria_toggled(if selected {
                                    Toggled::True
                                } else {
                                    Toggled::False
                                })
                                .text_size(px(13.))
                                .cursor_pointer()
                                .when(selected, |s| {
                                    s.bg(p.mode)
                                        .text_color(p.on_mode)
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(!selected, |s| s.hover(move |style| style.bg(p.hovered)))
                                .child(div().flex_1().min_w_0().truncate().child(name))
                                .when(selected, |s| s.child(icon(icons::Check, 14., p.on_mode)))
                                .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.change_profile(Change::Select(id), w, cx)
                                })),
                        )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .track_scroll(&d.profile_scroll);
        let add = |index: usize, preset: Preset, cx: &mut Context<Self>| {
            let caption = if preset == Preset::Empty {
                self.tr("command_empty")
            } else {
                preset.name().to_owned()
            };
            let hint = if preset == Preset::Empty {
                self.tr("command_new")
            } else {
                format!("{} · {}", self.tr("command_new"), preset.driver())
            };
            row()
                .id(("add-build-profile", index))
                .cursor_pointer()
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .gap(px(3.))
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_color(p.line)
                .role(Role::Button)
                .aria_label(format!("{} {}", self.tr("command_new"), caption))
                .text_size(px(12.))
                .text_color(p.accent)
                .hover(move |s| s.bg(p.hovered))
                .child(icon(icons::Plus, 12., p.accent))
                .child(caption)
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .on_click(
                    cx.listener(move |s, _, w, cx| s.change_profile(Change::Add(preset), w, cx)),
                )
        };
        div()
            .w(px(if narrow { 156. } else { 178. }))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .h_full()
            .py(px(12.))
            .px(px(10.))
            .gap(px(6.))
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .px(px(7.))
                    .child(label(self.tr("command_profiles"), p)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .vertical_scrollbar(&d.profile_scroll),
            )
            .child(div().h(px(1.)).bg(p.line).mb(px(3.)))
            .child(label(self.tr("command_new"), p))
            .child(
                row()
                    .gap(px(5.))
                    .child(add(0, Preset::Msvc, cx))
                    .child(add(1, Preset::Gcc, cx)),
            )
            .child(
                row()
                    .gap(px(5.))
                    .child(add(2, Preset::Clang, cx))
                    .child(add(3, Preset::Empty, cx)),
            )
    }

    fn profile_header(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let confirm = d.deleting_profile;
        let remove = self.tr(if confirm {
            "command_confirm_delete"
        } else {
            "command_delete"
        });
        let copy = self.tr("command_duplicate");
        row()
            .w_full()
            .gap(px(7.))
            .child(label(self.tr("command_name"), p))
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&d.build_inputs[NAME])
                        .h(px(33.))
                        .aria_label(self.tr("command_name")),
                ),
            )
            .child(
                tool("command_duplicate", icons::Copy, copy.clone(), false, p)
                    .role(Role::Button)
                    .aria_label(copy)
                    .on_click(
                        cx.listener(|s, _, w, cx| s.change_profile(Change::Duplicate, w, cx)),
                    ),
            )
            .child(
                row()
                    .id("command_delete")
                    .h(px(27.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .gap(px(4.))
                    .cursor_pointer()
                    .role(Role::Button)
                    .aria_label(remove.clone())
                    .text_color(p.stop)
                    .text_size(px(12.))
                    .hover(move |s| s.bg(p.hovered))
                    .child(icon(icons::X, 15., p.stop))
                    .when(confirm, |s| s.bg(p.hovered).child(remove.clone()))
                    .tooltip(move |w, cx| Tooltip::new(remove.clone()).build(w, cx))
                    .on_click(cx.listener(|s, _, w, cx| s.change_profile(Change::Remove, w, cx))),
            )
    }

    fn command_mode(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let selected = d.draft.native_commands.selected();
        let index = d.build_profile;
        let profile = PROFILES[index];
        let examples = row()
            .h(px(34.))
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(7.))
            .bg(p.hovered)
            .children(PROFILES.into_iter().enumerate().map(|(i, mode)| {
                let current = i == index;
                let text = self.tr(mode.label());
                let error = !current
                    && selected.is_some()
                    && Template::parse(&d.build_inputs[i].read(cx).value()).is_err();
                choice(row().id(("command-mode", i)), current, p)
                    .aria_label(text.clone())
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(!current, |s| s.hover(move |s| s.text_color(p.text)))
                    .child(text)
                    .when(error, |s| s.child(icon(icons::TriangleAlert, 13., p.stop)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(d) = &mut this.settings {
                            d.show_command_field(i, w, cx);
                            cx.notify();
                        }
                    }))
            }));
        row()
            .w_full()
            .gap(px(6.))
            .child(examples)
            .child(div().flex_1())
            .when_some(selected, |s, entry| {
                let clear = !d.build_inputs[index].read(cx).value().trim().is_empty();
                let preset = entry.preset;
                let caption = self.tr(if clear {
                    "command_clear"
                } else {
                    "command_example"
                });
                s.child(
                    row()
                        .id(("command-example", index))
                        .h(px(26.))
                        .px(px(7.))
                        .cursor_pointer()
                        .role(Role::Button)
                        .aria_label(caption.clone())
                        .rounded(px(5.))
                        .gap(px(5.))
                        .text_size(px(12.))
                        .text_color(p.accent)
                        .hover(move |s| s.bg(p.hovered))
                        .child(icon(
                            if clear {
                                icons::RotateCcw
                            } else {
                                icons::Braces
                            },
                            13.,
                            p.accent,
                        ))
                        .child(caption)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(d) = &mut this.settings {
                                let text = if clear {
                                    String::new()
                                } else {
                                    preset.example(profile)
                                };
                                d.set_build_line(index, text, w, cx);
                                cx.notify();
                            }
                        })),
                )
            })
    }

    pub(super) fn command_options(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let profiles = &d.draft.native_commands;
        let form = div().flex().flex_col().w_full().gap(px(10.));
        let Some(entry) = profiles.selected() else {
            return form
                .child(
                    row()
                        .gap(px(8.))
                        .h(px(33.))
                        .child(icon(icons::Hammer, 16., p.accent))
                        .child(label(self.tr("command_default"), p).text_size(px(14.))),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.muted)
                        .child(self.tr("command_pick")),
                )
                .child(self.command_mode(d, p, cx));
        };
        let index = d.build_profile;
        let state = &d.build_inputs[index];
        let invalid = Template::parse(&state.read(cx).value()).err();
        let problem = profiles.name_error(entry.id, &d.build_inputs[NAME].read(cx).value());
        let compatibility = match entry.preset {
            Preset::Gcc if cfg!(windows) => Some("command_gnu"),
            Preset::Msvc if !cfg!(windows) => Some("command_msvc"),
            _ => None,
        };
        let warning = |key: &'static str, color| {
            row()
                .gap(px(6.))
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(color)
                .child(icon(icons::TriangleAlert, 14., color))
                .child(div().flex_1().min_w_0().child(self.tr(key)))
        };
        form.child(self.profile_header(d, p, cx))
            .when_some(problem, |s, key| s.child(warning(key, p.stop)))
            .when_some(compatibility, |s, key| s.child(warning(key, p.config)))
            .child(self.command_mode(d, p, cx))
            .child(
                div().w_full().font_family(self.default_font.clone()).child(
                    Textarea::new(state)
                        .aria_label(format!(
                            "{} · {}",
                            self.tr("command_title"),
                            self.tr(PROFILES[index].label())
                        ))
                        .h(px(100.)),
                ),
            )
            .when_some(invalid, |s, key| s.child(warning(key, p.stop)))
    }

    fn variable_picker(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        row()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .children(
                VARIABLES
                    .into_iter()
                    .enumerate()
                    .map(|(index, (token, key))| {
                        let caption = self.tr(key);
                        let hint =
                            format!("{}  {} · {}", self.tr("command_insert"), token, caption);
                        row()
                            .id(("insert-command-variable", index))
                            .role(Role::Button)
                            .aria_label(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .cursor_pointer()
                            .h(px(28.))
                            .flex_1()
                            .min_w(px(182.))
                            .rounded(px(5.))
                            .bg(p.chrome)
                            .border_1()
                            .border_color(p.line)
                            .px(px(7.))
                            .gap(px(5.))
                            .text_size(px(12.))
                            .hover(move |s| s.bg(p.hovered).border_color(p.mode_edge))
                            .child(
                                div()
                                    .font_family(self.default_font.clone())
                                    .text_color(p.accent)
                                    .child(token),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_right()
                                    .truncate()
                                    .text_color(p.muted)
                                    .child(caption),
                            )
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(d) = &mut s.settings {
                                    d.insert_variable(index, w, cx);
                                    cx.notify();
                                }
                            }))
                    }),
            )
    }

    pub(super) fn command_preview(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let named = d.draft.native_commands.selected().is_some();
        let open = d.build_panel;
        let debug = d.preview_debug;
        let selected = open == Some(Panel::Preview);
        let buttons = [
            (Panel::Preview, icons::Terminal, "command_preview"),
            (Panel::Variables, icons::Braces, "command_variables"),
            (Panel::Help, icons::BookOpen, "command_guide"),
        ];
        let bar = row()
            .w_full()
            .gap(px(4.))
            .children(
                buttons
                    .into_iter()
                    .filter(|(panel, _, _)| named || *panel != Panel::Variables)
                    .map(|(panel, glyph, key)| {
                        let active = Some(panel) == open;
                        let text = self.tr(key);
                        let color = if active { p.on_mode } else { p.text };
                        row()
                            .id(key)
                            .h(px(28.))
                            .px(px(7.))
                            .gap(px(5.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .role(Role::Button)
                            .aria_label(text.clone())
                            .aria_toggled(if active {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .text_color(color)
                            .when(active, |s| s.bg(p.mode))
                            .when(!active, |s| s.hover(move |s| s.bg(p.hovered)))
                            .child(icon(glyph, 14., color))
                            .child(text)
                            .child(icon(
                                if active {
                                    icons::ChevronDown
                                } else {
                                    icons::ChevronRight
                                },
                                12.,
                                color,
                            ))
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mutate_settings(|d| d.toggle_command_panel(panel), cx);
                            }))
                    }),
            )
            .child(div().flex_1())
            .when(selected, |s| {
                let hint = self.tr("command_debug_preview");
                s.child(
                    row()
                        .id("command-debug-preview")
                        .role(Role::CheckBox)
                        .aria_label(hint.clone())
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .aria_toggled(if debug { Toggled::True } else { Toggled::False })
                        .h(px(26.))
                        .px(px(7.))
                        .rounded(px(5.))
                        .gap(px(5.))
                        .cursor_pointer()
                        .text_color(if debug { p.on_mode } else { p.muted })
                        .text_size(px(12.))
                        .when(debug, |s| {
                            s.bg(p.mode).child(icon(icons::Check, 13., p.on_mode))
                        })
                        .when(!debug, |s| s.child(icon(icons::Square, 12., p.muted)))
                        .child("F5")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mutate_settings(|d| d.toggle_debug_preview(), cx);
                        })),
                )
            });
        let panel = match open {
            Some(Panel::Preview) => {
                let profile = PROFILES[d.build_profile];
                let line = d.build_inputs[d.build_profile].read(cx).value();
                let Ok(text) = arguments(&line, profile, debug) else {
                    // The error is already next to the offending input.
                    return div().mt(px(10.)).child(bar);
                };
                div()
                    .id("argument-preview")
                    .w_full()
                    .overflow_x_scroll()
                    .px(px(11.))
                    .py(px(9.))
                    .rounded(px(7.))
                    .bg(p.chrome)
                    .border_1()
                    .border_color(p.line)
                    .font_family(self.default_font.clone())
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(p.text)
                    .child(text)
                    .into_any_element()
            }
            Some(Panel::Variables) => self.variable_picker(p, cx).into_any_element(),
            Some(Panel::Help) => div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(p.muted)
                .children(
                    [
                        if named {
                            "command_hint"
                        } else {
                            "command_auto_hint"
                        },
                        "command_help",
                        "command_abi",
                    ]
                    .map(|key| div().child(self.tr(key))),
                )
                .into_any_element(),
            None => return div().mt(px(10.)).child(bar),
        };
        div().w_full().mt(px(10.)).child(bar).child(
            div().w_full().mt(px(8.)).child(panel).with_animation(
                ("command-preview", d.revision),
                Animation::new(Duration::from_millis(150)),
                |s, t| s.opacity(0.72 + 0.28 * t),
            ),
        )
    }
}

fn arguments(
    line: &str,
    profile: crate::project::Profile,
    debug: bool,
) -> Result<String, &'static str> {
    let Some(template) = Template::parse(line)? else {
        return Ok(if debug {
            format!("litrityc --studio native {}", profile.name())
        } else {
            format!("litrityc --studio build native {} .", profile.name())
        });
    };
    let args = template.expand(&example_values(profile, debug))?;
    let text = std::iter::once(template.program)
        .chain(args)
        .map(|arg| {
            if arg.is_empty() || arg.contains([' ', '\t', '"', '\'', '|', '&', '<', '>', ';']) {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Ok(if text.chars().nth(420).is_some() {
        format!("{}…", text.chars().take(419).collect::<String>())
    } else {
        text
    })
}

#[cfg(test)]
mod tests {
    use super::{PROFILES, VARIABLES, arguments};

    #[test]
    fn inserted_variables_expand_in_both_preview_modes() {
        let flags = VARIABLES.map(|(name, _)| name).join(" ");
        let custom = format!("빌드 {flags}");
        for mode in PROFILES {
            for debug in [true, false] {
                let preview = arguments(&custom, mode, debug).unwrap();
                assert!(preview.starts_with("빌드 "));
                assert!(!preview.contains(['{', '}']));
                assert!(preview.ends_with(&format!("{} {}", mode.name(), u8::from(debug))));
                let auto = arguments("", mode, debug).unwrap();
                assert_eq!(auto.contains("build native"), !debug);
            }
        }
        assert_eq!(
            arguments("cc {source}", PROFILES[0], true),
            Err("command_output")
        );
    }
}
