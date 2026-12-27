//! The common actions are reachable from the code breadcrumb without a shortcut.
use super::*;
use gpui_kit::component::input::{GoToDefinition, ShowHover};

impl Studio {
    pub(super) fn assistant_controls(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut bar = row()
            .id("code-controls")
            .gap(px(4.))
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default());
        if let Some((at, n)) = self.assist.field_progress() {
            let next = if at == n {
                "field_finish"
            } else {
                "field_next"
            };
            let tip = self.tr("field_prev");
            bar = bar.child(
                row()
                    .rounded(px(6.))
                    .bg(p.mode)
                    .h(px(25.))
                    .gap(px(4.))
                    .px(px(4.))
                    .when(at > 1, |r| {
                        r.child(
                            row()
                                .id("previous-field")
                                .size(px(19.))
                                .rounded(px(4.))
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(p.hovered))
                                .child(icon(icons::ChevronLeft, 14., p.on_mode))
                                .tooltip(move |w, cx| {
                                    Tooltip::new(format!("{tip}   Shift+Tab")).build(w, cx)
                                })
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.advance_field(true, w, cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .text_color(p.on_mode)
                            .px(px(3.))
                            .child(format!("{at}/{n}")),
                    )
                    .child(
                        row()
                            .id("next-field")
                            .h_full()
                            .gap(px(2.))
                            .px(px(3.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hovered))
                            .text_color(p.on_mode)
                            .child(self.tr(next))
                            .child(icon(
                                if at == n {
                                    icons::Check
                                } else {
                                    icons::ChevronRight
                                },
                                13.,
                                p.on_mode,
                            ))
                            .tooltip({
                                let text = self.tr(next);
                                move |w, cx| Tooltip::new(format!("{text}   Tab")).build(w, cx)
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.advance_field(false, w, cx);
                            })),
                    )
                    .child(
                        tool(
                            "end-snippet",
                            icons::X,
                            format!("{}   Esc", self.tr("close")),
                            false,
                            p,
                        )
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.close_choices(w, cx);
                            s.end_fields(cx);
                        })),
                    ),
            );
        }
        bar.child(
            row()
                .id("code-tools")
                .h(px(24.))
                .px(px(7.))
                .gap(px(5.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(move |s| s.bg(p.hovered))
                .when(self.assist.tools_open, |s| {
                    s.bg(p.mode).text_color(p.on_mode)
                })
                .child(icon(icons::CodeXml, 15., p.accent))
                .child(self.tr("assistance"))
                .child(icon(icons::ChevronDown, 12., p.muted))
                .on_click(cx.listener(|s, _, w, cx| {
                    let opening = !s.assist.tools_open;
                    if let Some(i) = s.current {
                        s.tabs[i].editor.focus_handle(cx).focus(w, cx);
                    }
                    s.close_choices(w, cx);
                    s.assist.close_signature();
                    s.assist.tools_open = opening;
                    cx.notify();
                })),
        )
    }

    pub(super) fn assistant_panel(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut menu = div()
            .id("code-assistant-menu")
            .absolute()
            .top(px(117.))
            .right(px(38.))
            .w(px(280.))
            .occlude()
            .shadow_lg()
            .p(px(5.))
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.line)
            .text_color(p.text)
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_mouse_down_out(cx.listener(|s, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left {
                    s.assist.tools_open = false;
                    cx.notify();
                }
            }));
        for (key, glyph) in [
            ("complete", icons::CodeXml),
            ("parameters", icons::Braces),
            ("quick_info", icons::BookOpen),
            ("definition", icons::CornerDownRight),
            ("next_problem", icons::TriangleAlert),
        ] {
            menu = menu.child(
                row()
                    .id(key)
                    .gap(px(9.))
                    .px(px(8.))
                    .h(px(31.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hovered))
                    .child(icon(glyph, 15., p.accent))
                    .child(div().min_w_0().truncate().flex_1().child(self.tr(key)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(self.prefs.display_key(key, cx)),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.assist.tools_open = false;
                        cx.notify();
                        let action: Box<dyn gpui_kit::Action> = match key {
                            "complete" => Box::new(Suggest),
                            "parameters" => Box::new(ParameterInfo),
                            "quick_info" => Box::new(ShowHover),
                            "definition" => Box::new(GoToDefinition),
                            _ => Box::new(NextProblem),
                        };
                        w.dispatch_action(action, cx);
                    })),
            );
        }
        menu
    }
}
