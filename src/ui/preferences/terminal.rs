use super::*;

impl Studio {
    pub(super) fn terminal_options(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(label(self.tr("terminal_location"), p))
            .children(
                [
                    (false, "terminal_inside", icons::PanelBottom),
                    (true, "terminal_outside", icons::Terminal),
                ]
                .into_iter()
                .map(|(external, key, glyph)| {
                    let checked = external == d.draft.external_terminal;
                    let color = if checked { p.on_mode } else { p.text };
                    row()
                        .id(key)
                        .role(Role::RadioButton)
                        .aria_label(self.tr(key))
                        .aria_toggled(if checked {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .h(px(46.))
                        .flex_shrink_0()
                        .px(px(12.))
                        .gap(px(10.))
                        .border_1()
                        .rounded(px(8.))
                        .border_color(if checked { p.mode_edge } else { p.line })
                        .text_color(color)
                        .cursor_pointer()
                        .when(checked, |s| s.bg(p.mode))
                        .when(!checked, |s| s.hover(move |s| s.bg(p.hovered)))
                        .child(icon(glyph, 16., color))
                        .child(div().flex_1().min_w_0().truncate().child(self.tr(key)))
                        .when(checked, |s| s.child(icon(icons::Check, 16., color)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mutate_settings(
                                |d| d.change(|p| p.external_terminal = external),
                                cx,
                            )
                        }))
                }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .text_color(p.muted)
                    .child(self.tr("terminal_help")),
            )
    }

    pub(super) fn terminal_preview(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let outside = d.draft.external_terminal;
        let title = self.tr(if outside {
            "terminal_outside"
        } else {
            "terminal_inside"
        });
        let prompt = self.tr("terminal_preview");
        let example = self.tr("terminal_example");
        let answer = self.tr("terminal_response").replace("{name}", &example);
        let family = Theme::global(cx).mono_font_family.clone();
        let sample = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(9.))
            .border_1()
            .border_color(p.line)
            .bg(p.canvas)
            .child(
                row()
                    .h(px(31.))
                    .rounded_tl(px(8.))
                    .rounded_tr(px(8.))
                    .flex_shrink_0()
                    .bg(p.chrome)
                    .px(px(10.))
                    .gap(px(6.))
                    .child(icon(icons::FileText, 13., p.folder))
                    .child("main.lits"),
            )
            .child(
                div().flex().flex_col().p(px(13.)).gap(px(8.)).children(
                    [(0.52, p.folder), (0.75, p.accent), (0.33, p.config)]
                        .into_iter()
                        .map(|(w, c)| {
                            div()
                                .rounded(px(3.))
                                .bg(c)
                                .opacity(0.5)
                                .h(px(5.))
                                .w(relative(w))
                        }),
                ),
            )
            .with_animation(
                ("terminal-preview", d.revision),
                Animation::new(Duration::from_millis(1050)),
                move |view, t| {
                    #[cfg(test)]
                    crate::frame_probe::sample_frame(t);
                    let open = (t * 3.).min(1.);
                    let shift = (1. - open).powi(3) * 25.;
                    let typed = ((t - 0.27) * 2.5).clamp(0., 1.);
                    let count = (example.chars().count() as f32 * typed).round() as usize;
                    let text = example.chars().take(count).collect::<String>();
                    view.child(
                        div()
                            .absolute()
                            .bottom(px(if outside { 23. - shift } else { 0. }))
                            .left(px(if outside { 23. } else { 0. }))
                            .right(px(if outside { 14. } else { 0. }))
                            .h(px(if outside { 104. } else { 104. - shift }))
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .bg(p.panel)
                            .when(outside, |s| {
                                s.rounded(px(8.))
                                    .border_1()
                                    .border_color(p.mode_edge)
                                    .shadow_md()
                            })
                            .when(!outside, |s| {
                                s.border_t_1()
                                    .border_color(p.line)
                                    .rounded_bl(px(8.))
                                    .rounded_br(px(8.))
                            })
                            .child(
                                row()
                                    .h(px(30.))
                                    .flex_shrink_0()
                                    .px(px(11.))
                                    .gap(px(7.))
                                    .bg(if outside { p.mode } else { p.chrome })
                                    .when(outside, |s| s.rounded_tl(px(7.)).rounded_tr(px(7.)))
                                    .text_color(if outside { p.on_mode } else { p.text })
                                    .child(icon(
                                        icons::Terminal,
                                        14.,
                                        if outside { p.on_mode } else { p.accent },
                                    ))
                                    .child(title.clone())
                                    .child(div().flex_1())
                                    .child(icon(icons::X, 12., p.muted)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .p(px(11.))
                                    .gap(px(5.))
                                    .font_family(family.clone())
                                    .child(
                                        row()
                                            .gap(px(5.))
                                            .child(format!("{prompt}>"))
                                            .child(text)
                                            .when(t < 0.72, |s| {
                                                s.child(div().w(px(2.)).h(px(15.)).bg(p.accent))
                                            }),
                                    )
                                    .when(t >= 0.72, |s| {
                                        s.child(
                                            div()
                                                .truncate()
                                                .text_color(p.accent)
                                                .child(answer.clone()),
                                        )
                                    }),
                            ),
                    )
                },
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
                            .id("replay-terminal")
                            .h(px(26.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .gap(px(5.))
                            .cursor_pointer()
                            .text_color(p.accent)
                            .text_size(px(12.))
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
            .child(sample)
    }
}
