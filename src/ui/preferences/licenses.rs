use super::*;
use crate::settings::licenses::{NOTICES, Reader};

impl Studio {
    pub(super) fn license_reader(
        &self,
        reader: &Reader,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let notice = &NOTICES[reader.index];
        let list = div()
            .id("license-list")
            .w(relative(0.28))
            .max_w(px(222.))
            .h_full()
            .overflow_y_scroll()
            .p(px(12.))
            .border_r_1()
            .border_color(p.line)
            .child(label(self.tr("license_components"), p).m(px(8.)))
            .children(NOTICES.iter().enumerate().map(|(index, item)| {
                let selected = index == reader.index;
                let color = if selected { p.on_mode } else { p.text };
                row()
                    .id(("license", index))
                    .role(Role::RadioButton)
                    .aria_label(format!("{} · {}", item.name, item.license))
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .cursor_pointer()
                    .text_color(color)
                    .border_1()
                    .border_color(if selected { p.mode_edge } else { p.panel })
                    .rounded(px(7.))
                    .p(px(9.))
                    .mb(px(4.))
                    .gap(px(5.))
                    .when(selected, |s| s.bg(p.mode))
                    .when(!selected, |s| s.hover(move |s| s.bg(p.hovered)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).child(item.name))
                            .child(
                                div()
                                    .mt(px(3.))
                                    .text_size(px(12.))
                                    .text_color(if selected { color } else { p.muted })
                                    .child(item.license),
                            ),
                    )
                    .when(selected, |s| s.child(icon(icons::Check, 14., color)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mutate_settings(|d| d.licenses.select(index), cx)
                    }))
            }));
        let toolbar = row()
            .h(px(48.))
            .flex_shrink_0()
            .px(px(16.))
            .gap(px(8.))
            .border_b_1()
            .border_color(p.line)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{}  ·  {}", notice.name, notice.license)),
            )
            .child(
                row()
                    .id("license-copy")
                    .role(Role::Button)
                    .aria_label(self.tr("license_copy"))
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(p.accent)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hovered))
                    .child(icon(
                        if reader.copied {
                            icons::Check
                        } else {
                            icons::Copy
                        },
                        14.,
                        p.accent,
                    ))
                    .child(self.tr(if reader.copied {
                        "license_copied"
                    } else {
                        "license_copy"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(dialog) = &mut this.settings {
                            dialog.licenses.copy(cx);
                            cx.notify();
                        }
                    })),
            );
        let document = div()
            .id("license-document")
            .size_full()
            .track_scroll(&reader.scroll)
            .overflow_y_scroll()
            .whitespace_normal()
            .text_size(px(13.))
            .line_height(px(20.))
            .px(px(20.))
            .py(px(14.))
            .child(div().child(notice.text))
            .when_some(notice.changes, |s, changes| {
                s.child(
                    label(self.tr("license_changes"), p)
                        .mt(px(18.))
                        .pt(px(12.))
                        .mb(px(8.))
                        .border_t_1()
                        .border_color(p.line),
                )
                .child(div().child(changes))
            });
        row().w_full().min_h_0().flex_1().child(list).child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(toolbar)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .bg(p.canvas)
                        .child(document)
                        .child(
                            div().absolute().inset_0().child(
                                Scrollbar::vertical(&reader.scroll)
                                    .mode(ScrollbarMode::Always)
                                    .viewport_from_layout(),
                            ),
                        ),
                ),
        )
    }
}
