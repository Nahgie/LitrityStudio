use super::*;
use crate::settings::{COMMANDS, Dialog, Page, Preferences};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{ScrollableElement, Scrollbar, ScrollbarMode};
use std::time::Duration;

mod commands;
mod core;
mod licenses;
mod preview;
mod terminal;
use preview::Sample;

fn sample_color(dark: bool, night: u32, day: u32) -> Hsla {
    rgb(if dark { night } else { day }).into()
}

fn label(text: String, p: Palette) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(text)
}

fn toggle(
    id: &'static str,
    on: bool,
    p: Palette,
    state: String,
    name: String,
    focus: &FocusHandle,
) -> Stateful<Div> {
    let track = if on { p.mode_edge } else { p.panel };
    let thumb = if on { p.knob } else { p.muted };
    row()
        .id(id)
        .track_focus(focus)
        .role(Role::Switch)
        .aria_label(name)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .px(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(p.panel)
        .focus_visible(move |s| s.border_color(p.mode_edge))
        .flex_shrink_0()
        .h(px(28.))
        .gap(px(7.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if on { p.text } else { p.muted })
        .child(state)
        .child(
            row()
                .w(px(39.))
                .h(px(22.))
                .px(px(3.))
                .border_1()
                .border_color(if on { track } else { p.muted })
                .rounded(px(11.))
                .bg(track)
                .when(on, |s| s.justify_end())
                .child(div().size(px(14.)).rounded(px(7.)).bg(thumb)),
        )
}

impl Studio {
    fn switch_label(&self, on: bool) -> String {
        self.tr(if on { "switch_on" } else { "switch_off" })
    }

    fn visibility_slider(&self, d: &Dialog, tab: bool, p: Palette) -> Div {
        use gpui_kit::component::slider::Slider;
        let (state, name, percent) = if tab {
            (&d.tabs, self.tr("tab_opacity"), d.draft.tab_opacity)
        } else {
            (&d.spaces, self.tr("space_opacity"), d.draft.space_opacity)
        };
        row()
            .gap(px(10.))
            .h(px(26.))
            .child(
                label(name.clone(), p)
                    .w(px(126.))
                    .max_w(relative(0.49))
                    .flex_shrink_0()
                    .truncate(),
            )
            .child(
                div().flex_1().min_w(px(32.)).px(px(5.)).child(
                    Slider::new(state)
                        .bg(p.slider)
                        .text_color(p.slider_thumb)
                        .accessibility_label(name),
                ),
            )
            .child(
                div()
                    .w(px(38.))
                    .text_right()
                    .text_size(px(12.))
                    .text_color(p.text)
                    .child(format!("{percent}%")),
            )
    }

    fn number_control(&self, value: usize, font: bool, p: Palette, cx: &mut Context<Self>) -> Div {
        let (lo, hi) = if font { (10, 32) } else { (1, 8) };
        let button = |plus: bool, cx: &mut Context<Self>| {
            let enabled = if plus { value < hi } else { value > lo };
            row()
                .id(("change-number", font as usize * 2 + plus as usize))
                .size(px(30.))
                .rounded(px(5.))
                .justify_center()
                .when(!enabled, |s| s.opacity(0.25))
                .child(icon(
                    if plus { icons::Plus } else { icons::Minus },
                    14.,
                    p.text,
                ))
                .when(enabled, |s| {
                    s.cursor_pointer()
                        .hover(move |s| s.bg(p.hovered))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mutate_settings(
                                |d| {
                                    d.change(|draft| {
                                        let n = if plus { value + 1 } else { value - 1 };
                                        if font {
                                            draft.font_size = n as u8;
                                        } else {
                                            draft.width = n;
                                        }
                                    })
                                },
                                cx,
                            )
                        }))
                })
        };
        row()
            .gap(px(4.))
            .p(px(2.))
            .rounded(px(7.))
            .border_1()
            .border_color(p.line)
            .bg(p.canvas)
            .child(button(false, cx))
            .child(div().w(px(43.)).text_center().child(if font {
                format!("{value} px")
            } else {
                value.to_string()
            }))
            .child(button(true, cx))
    }

    fn space_options(&self, dialog: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let draft = &dialog.draft;
        let choose = row()
            .w_full()
            .gap(px(4.))
            .rounded(px(8.))
            .p(px(3.))
            .bg(p.hovered)
            .children(
                [(false, "indent_spaces"), (true, "indent_tabs")]
                    .into_iter()
                    .map(|(tabs, key)| {
                        let selected = tabs == draft.tabs;
                        choice(row().id(key), selected, p)
                            .aria_label(self.tr(key))
                            .h(px(31.))
                            .flex_1()
                            .justify_center()
                            .gap(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(!selected, |s| s.hover(move |s| s.text_color(p.text)))
                            .child(self.tr(key))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mutate_settings(|d| d.change(|draft| draft.tabs = tabs), cx)
                            }))
                    }),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(label(self.tr("indent_style"), p))
            .child(choose)
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(label(self.tr("tab_width"), p))
                    .child(self.number_control(draft.width, false, p, cx)),
            )
            .child(div().w_full().h(px(1.)).bg(p.line))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(label(self.tr("show_whitespace"), p))
                    .child(
                        toggle(
                            "show-space",
                            draft.whitespace,
                            p,
                            self.switch_label(draft.whitespace),
                            self.tr("show_whitespace"),
                            &dialog.switch_focus,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mutate_settings(
                                |d| d.change(|draft| draft.whitespace = !draft.whitespace),
                                cx,
                            )
                        })),
                    ),
            )
            .child(self.visibility_slider(dialog, false, p))
            .child(self.visibility_slider(dialog, true, p))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(p.muted)
                    .child(self.tr("marker_help")),
            )
    }

    fn font_options(&self, dialog: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let default = self.tr("font_default");
        let family = if dialog.draft.family.is_empty() {
            default.clone()
        } else {
            dialog.draft.family.clone()
        };
        // Only materialize rows in view. Font enumeration and filtering are
        // separate from the preview animation's render loop.
        let options = uniform_list(
            "font-list",
            dialog.matches.len() + 1,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = &this.settings else {
                    return Vec::new();
                };
                range
                    .filter_map(|ix| {
                        let name = if ix == 0 {
                            String::new()
                        } else {
                            d.fonts.get(*d.matches.get(ix - 1)?)?.clone()
                        };
                        let current = d.draft.family == name;
                        let caption = if name.is_empty() {
                            default.clone()
                        } else {
                            name.clone()
                        };
                        Some(
                            row()
                                .id(("font-item", ix))
                                .w_full()
                                .rounded(px(4.))
                                .px(px(8.))
                                .gap(px(5.))
                                .h(px(27.))
                                .cursor_pointer()
                                .when(current, |s| s.bg(p.mode).text_color(p.on_mode))
                                .when(!current, |s| s.hover(move |s| s.bg(p.hovered)))
                                .child(div().flex_1().truncate().child(caption))
                                .when(current, |s| s.child(icon(icons::Check, 14., p.on_mode)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mutate_settings(
                                        |d| d.change(|draft| draft.family = name.clone()),
                                        cx,
                                    )
                                })),
                        )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .track_scroll(&dialog.font_scroll);
        let fonts = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(100.))
            .overflow_hidden()
            .p(px(4.))
            .bg(p.canvas)
            .rounded(px(7.))
            .border_1()
            .border_color(p.line)
            .child(options)
            .vertical_scrollbar(&dialog.font_scroll)
            .when(dialog.matches.is_empty(), |s| {
                s.child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(self.tr("no_fonts")),
                )
            });
        div()
            .flex()
            .flex_col()
            .h_full()
            .gap(px(9.))
            .child(
                row()
                    .justify_between()
                    .child(label(self.tr("font_size"), p))
                    .child(self.number_control(dialog.draft.font_size as usize, true, p, cx)),
            )
            .child(
                row()
                    .gap(px(9.))
                    .child(label(self.tr("font_family"), p))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_right()
                            .text_color(p.muted)
                            .child(family),
                    ),
            )
            .child(Input::new(&dialog.search))
            .child(fonts)
    }

    fn theme_options(&self, dialog: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let choices = [(false, "light", icons::Sun), (true, "dark", icons::Moon)];
        div()
            .flex()
            .flex_col()
            .gap(px(13.))
            .child(label(self.tr("theme_tab"), p))
            .children(choices.into_iter().map(|(dark, key, glyph)| {
                let current = dark == dialog.draft.dark;
                let card = div()
                    .w(px(68.))
                    .h(px(42.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.line)
                    .bg(sample_color(dark, 0x151a22, 0xffffff))
                    .children(
                        [
                            (0.7, 0xc394ed, 0x9861b2),
                            (0.96, 0x6bd5c1, 0x187c6d),
                            (0.54, 0x9abcf4, 0x5b7da8),
                        ]
                        .into_iter()
                        .map(move |(width, night, day)| {
                            div()
                                .w(relative(width))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(sample_color(dark, night, day))
                        }),
                    );
                row()
                    .id(key)
                    .role(Role::RadioButton)
                    .aria_label(self.tr(key))
                    .aria_toggled(if current {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .h(px(66.))
                    .rounded(px(9.))
                    .px(px(11.))
                    .gap(px(10.))
                    .border_1()
                    .border_color(if current { p.mode_edge } else { p.line })
                    .cursor_pointer()
                    .when(current, |s| s.bg(p.mode).text_color(p.on_mode))
                    .when(!current, |s| s.hover(move |s| s.bg(p.hovered)))
                    .child(card)
                    .child(icon(glyph, 15., p.muted))
                    .child(div().flex_1().truncate().child(self.tr(key)))
                    .when(current, |s| s.child(icon(icons::Check, 16., p.on_mode)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mutate_settings(|d| d.change(|draft| draft.dark = dark), cx)
                    }))
            }))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .text_color(p.muted)
                    .child(self.tr("theme_help")),
            )
    }

    fn key_options(&self, dialog: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        // As with the font picker, create rows only for the visible range.
        // Formatting every binding on each preview frame is expensive.
        let keys = uniform_list(
            "shortcut-list",
            COMMANDS.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = &this.settings else {
                    return Vec::new();
                };
                range
                    .map(|ix| {
                        let item = &COMMANDS[ix];
                        let current = d.command == ix;
                        let waiting = current && d.recording;
                        let key = if waiting {
                            this.tr("press_shortcut")
                        } else {
                            d.draft.display_key(item.id, cx)
                        };
                        let title = this.tr(item.id);
                        let hint = format!("{title}   {key}");
                        row()
                            .id(("shortcut", ix))
                            .role(Role::Button)
                            .aria_label(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .w_full()
                            .h(px(36.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .border_l_2()
                            .border_color(if current { p.mode_edge } else { p.panel })
                            .when(current, |s| {
                                s.bg(p.mode)
                                    .text_color(p.on_mode)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!current, |s| s.hover(move |s| s.bg(p.hovered)))
                            .when(current, |s| s.child(icon(icons::Check, 13., p.on_mode)))
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .child(
                                div()
                                    .max_w(relative(0.61))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(if current { p.accent } else { p.text })
                                    .px(px(7.))
                                    .py(px(2.))
                                    .border_1()
                                    .border_color(if waiting { p.accent } else { p.line })
                                    .rounded(px(5.))
                                    .bg(p.canvas)
                                    .child(key),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.mutate_settings(
                                    |d| {
                                        d.change(|_| {});
                                        d.recording = !current || !d.recording;
                                        d.command = ix;
                                    },
                                    cx,
                                );
                                if let Some(d) = &this.settings {
                                    d.focus.focus(w, cx);
                                }
                            }))
                    })
                    .collect()
            }),
        )
        .flex_1()
        .w_full()
        .min_h_0()
        .track_scroll(&dialog.key_scroll);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .h_full()
            .child(
                div()
                    .text_color(p.muted)
                    .text_size(px(12.))
                    .child(self.tr("keys_help")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(108.))
                    .pr(px(10.))
                    .overflow_hidden()
                    .child(keys)
                    .vertical_scrollbar(&dialog.key_scroll),
            )
    }

    fn settings_preview(
        &self,
        d: &Dialog,
        p: Palette,
        area: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let draft = &d.draft;
        let family: SharedString = if draft.family.is_empty() {
            self.default_font.clone()
        } else {
            draft.family.clone().into()
        };
        let command = COMMANDS[d.command].id;
        let caption = match d.page {
            Page::Core => return self.core_preview(d, p, cx),
            Page::Licenses => return div(),
            Page::Build => return self.command_preview(d, p, cx),
            Page::Terminal => return self.terminal_preview(d, p, cx),
            Page::Keys => self.tr(command),
            Page::Theme => self.tr(if draft.dark { "dark" } else { "light" }),
            Page::Space => format!(
                "{}  {}   ·   {}",
                self.tr(if draft.tabs {
                    "indent_tabs"
                } else {
                    "indent_spaces"
                }),
                draft.width,
                self.tr(if draft.whitespace {
                    "visible_spaces"
                } else {
                    "hidden_spaces"
                })
            ),
            Page::Font => format!("{}   ·   {} px", family, draft.font_size),
        };
        let system = cx.text_system();
        let face = system.resolve_font(&font(family.clone()));
        let em = px(f32::from(draft.font_size));
        let space = system
            .advance(face, em, ' ')
            .map(|s| f32::from(s.width) / f32::from(em))
            .unwrap_or(0.6)
            .clamp(0.18, 1.2);
        let previous_font = if d.previous.family.is_empty() {
            self.default_font.clone()
        } else {
            d.previous.family.clone().into()
        };
        let sample = Sample {
            before: (&d.previous).into(),
            now: draft.into(),
            section: d.page,
            font: family,
            previous_font,
            command,
            area,
            space,
            example: self.tr("preview_font"),
            key: draft.display_key(command, cx),
            label: caption,
        };
        let preview = div()
            .flex()
            .flex_col()
            .w_full()
            .min_h_0()
            .flex_1()
            .overflow_hidden()
            .border_1()
            .border_color(p.line)
            .rounded(px(preview::RADIUS))
            .with_animation(
                ("sample", d.revision),
                Animation::new(Duration::from_millis(900)),
                move |view, t| sample.render(view, t),
            );
        div()
            .flex()
            .flex_col()
            .h_full()
            .gap(px(9.))
            .child(
                row()
                    .h(px(26.))
                    .flex_shrink_0()
                    .child(label(self.tr("preview"), p))
                    .child(div().flex_1())
                    .child(
                        row()
                            .id("play-preview")
                            .h(px(26.))
                            .gap(px(5.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .text_color(p.accent)
                            .text_size(px(12.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hovered))
                            .child(icon(icons::Play, 13., p.accent))
                            .child(self.tr("replay"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mutate_settings(
                                    |d| d.revision = d.revision.wrapping_add(1),
                                    cx,
                                )
                            })),
                    ),
            )
            .child(preview)
            .when(d.page == Page::Keys, |s| {
                s.child(
                    row()
                        .gap(px(6.))
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.muted)
                                .child(self.tr(if d.recording {
                                    "record_help"
                                } else {
                                    "keys_sample"
                                })),
                        )
                        .child(
                            row()
                                .id("reset-key")
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(p.accent)
                                .gap(px(4.))
                                .child(icon(icons::RotateCcw, 12., p.accent))
                                .child(self.tr("reset_key"))
                                .on_click(cx.listener(|this, _, _, cx| this.assign_key(None, cx))),
                        ),
                )
            })
    }

    pub(super) fn settings_modal(
        &self,
        d: &Dialog,
        p: Palette,
        size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let short = size.height < px(590.);
        let narrow = size.width < px(830.);
        let pad = if short || narrow { 13. } else { 22. };
        let pages = [
            (Page::Space, icons::Pilcrow),
            (Page::Font, icons::Type),
            (Page::Theme, icons::Palette),
            (Page::Core, icons::Layers),
            (Page::Build, icons::Hammer),
            (Page::Terminal, icons::Terminal),
            (Page::Keys, icons::Keyboard),
            (Page::Licenses, icons::FileText),
        ];
        let header = row()
            .h(px(if short { 43. } else { 58. }))
            .flex_shrink_0()
            .px(px(pad))
            .gap(px(9.))
            .child(icon(icons::Settings, 18., p.accent))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.tr("settings")),
            )
            .child(div().flex_1())
            .child(
                tool("close-settings", icons::X, self.tr("close"), false, p)
                    .on_click(cx.listener(|this, _, w, cx| this.cancel_settings(w, cx))),
            );
        let nav = row()
            .px(px(pad))
            .gap(px(if narrow { 2. } else { 5. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.line)
            .children(pages.into_iter().map(|(page, glyph)| {
                let current = d.page == page;
                let color = if current { p.accent } else { p.muted };
                let title = self.tr(page.label());
                row()
                    .id(page.label())
                    .role(Role::RadioButton)
                    .aria_toggled(if current {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .aria_label(title.clone())
                    .min_w_0()
                    .px(px(if narrow { 5. } else { 8. }))
                    .h(px(38.))
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_color(color)
                    .font_weight(FontWeight::MEDIUM)
                    .border_b_2()
                    .border_color(if current { p.accent } else { p.panel })
                    .when(!current, |s| s.hover(move |s| s.text_color(p.text)))
                    .when(!narrow, |s| s.child(icon(glyph, 15., color)))
                    .child(div().min_w_0().truncate().child(title.clone()))
                    .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(d) = &mut this.settings {
                            d.select(page, w, cx);
                            cx.notify();
                        }
                    }))
            }));
        let content = match d.page {
            Page::Space => self.space_options(d, p, cx),
            Page::Theme => self.theme_options(d, p, cx),
            Page::Font => self.font_options(d, p, cx),
            Page::Core => self.core_options(d, p, cx),
            Page::Build => self.command_options(d, p, cx),
            Page::Terminal => self.terminal_options(d, p, cx),
            Page::Keys => self.key_options(d, p, cx),
            Page::Licenses => self.license_reader(&d.licenses, p, cx),
        };
        let build = d.page == Page::Build;
        // The frame and navigation depend only on the viewport. Switching
        // pages, changing a profile or showing errors never moves the buttons.
        let panel_width = (size.width - px(36.)).min(px(856.));
        let panel_height = (size.height - px(34.)).min(px(523.));
        let preview_area = Size {
            width: ((panel_width - px(2.)) * 0.565 - px(2. * pad + 2.)).max(px(1.)),
            height: (panel_height
                - px(if short { 43. + 50. } else { 58. + 63. })
                - px(39. + 2. + 2. * pad + 35. + 2.)
                - px(if d.page == Page::Keys { 28. } else { 0. }))
            .max(px(1.)),
        };
        let body = if d.page == Page::Licenses {
            content
        } else if build {
            row()
                .w_full()
                .min_h_0()
                .flex_1()
                .child(self.profile_sidebar(d, narrow, p, cx))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(
                            div()
                                .id("native-command-options")
                                .size_full()
                                .px(px(pad))
                                .py(px(12.))
                                .overflow_y_scroll()
                                .track_scroll(&d.build_scroll)
                                .child(content)
                                .child(self.settings_preview(d, p, preview_area, cx)),
                        )
                        .child(
                            div().absolute().inset_0().child(
                                Scrollbar::vertical(&d.build_scroll)
                                    .mode(ScrollbarMode::Always)
                                    .viewport_from_layout(),
                            ),
                        ),
                )
        } else {
            row()
                .w_full()
                .min_h_0()
                .flex_1()
                .items_start()
                .child(
                    div()
                        .id("settings-options")
                        .w(relative(0.435))
                        .h_full()
                        .p(px(pad))
                        .border_r_1()
                        .border_color(p.line)
                        .overflow_y_scroll()
                        .child(content),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .p(px(pad))
                        .child(self.settings_preview(d, p, preview_area, cx)),
                )
        };
        let footer = row()
            .h(px(if short { 50. } else { 63. }))
            .px(px(pad))
            .border_t_1()
            .border_color(p.line)
            .gap(px(10.))
            .flex_shrink_0()
            .children((d.page != Page::Licenses).then(|| {
                row()
                    .id("settings-defaults")
                    .px(px(7.))
                    .gap(px(6.))
                    .h(px(30.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(p.muted)
                    .hover(move |s| s.bg(p.hovered).text_color(p.text))
                    .child(icon(icons::RotateCcw, 14., p.muted))
                    .child(self.tr(if build {
                        "command_restore_auto"
                    } else {
                        "reset_section"
                    }))
                    .on_click(cx.listener(|this, _, w, cx| {
                        if this
                            .settings
                            .as_ref()
                            .is_some_and(|d| d.page == Page::Build)
                        {
                            return this.change_profile(
                                settings::commands::Change::Select(None),
                                w,
                                cx,
                            );
                        }
                        this.mutate_settings(
                            |d| {
                                d.recording = false;
                                let page = d.page;
                                if page == Page::Core {
                                    d.selected = d.automatic.clone();
                                }
                                d.change(|prefs| match page {
                                    Page::Space => {
                                        prefs.tabs = false;
                                        prefs.width = 4;
                                        prefs.whitespace = false;
                                        prefs.space_opacity = Preferences::default().space_opacity;
                                        prefs.tab_opacity = Preferences::default().tab_opacity;
                                    }
                                    Page::Theme => prefs.dark = true,
                                    Page::Font => {
                                        prefs.family.clear();
                                        prefs.font_size = 15;
                                    }
                                    Page::Core => {
                                        prefs.assistance = true;
                                        prefs.core = None;
                                    }
                                    Page::Build | Page::Licenses => {}
                                    Page::Terminal => prefs.external_terminal = false,
                                    Page::Keys => prefs.keys.clear(),
                                });
                            },
                            cx,
                        );
                        if let Some(d) = &this.settings
                            && d.page == Page::Space
                        {
                            d.sync_levels(w, cx);
                        }
                    }))
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(p.stop)
                    .text_size(px(12.))
                    .max_h(px(if short { 44. } else { 56. }))
                    .overflow_hidden()
                    .child(d.error.clone().unwrap_or_default()),
            )
            .child(
                row()
                    .id("settings-cancel")
                    .h(px(32.))
                    .px(px(16.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(p.line)
                    .hover(move |s| s.bg(p.hovered))
                    .child(self.tr("cancel"))
                    .on_click(cx.listener(|this, _, w, cx| this.cancel_settings(w, cx))),
            )
            .child(
                row()
                    .id("settings-save")
                    .h(px(32.))
                    .px(px(19.))
                    .rounded(px(6.))
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(d.recording, |s| s.bg(p.hovered).text_color(p.muted))
                    .when(!d.recording, |s| {
                        s.cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|this, _, w, cx| this.save_settings(w, cx)))
                    })
                    .child(self.tr("save")),
            );
        div()
            .id("settings-modal")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x060c158c))
            .track_focus(&d.focus)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(13.))
                    .border_1()
                    .border_color(p.line)
                    .shadow_lg()
                    .bg(p.panel)
                    .text_color(p.text)
                    .text_size(px(13.))
                    .w(panel_width)
                    .h(panel_height)
                    .child(header)
                    .child(nav)
                    .child(body)
                    .child(footer),
            )
    }
}
