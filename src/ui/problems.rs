use super::*;
use lsp_types::{DiagnosticSeverity, NumberOrString};

impl Studio {
    pub(super) fn problem_status(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let (errors, warnings) = self.assist.counts();
        let failure = self.assist.status.as_ref().and_then(|t| t.as_ref().err());
        let hint = match failure {
            Some(error) => self.tr(error.key()),
            None => self
                .tr("problems_hint")
                .replace("{errors}", &errors.to_string())
                .replace("{warnings}", &warnings.to_string()),
        };
        row()
            .id("diagnostics")
            .gap(px(5.))
            .px(px(6.))
            .h_full()
            .cursor_pointer()
            .flex_shrink_0()
            .when(self.assist.panel, |s| s.bg(p.selected))
            .hover(move |s| s.bg(p.hovered))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .when(failure.is_some(), |s| {
                s.child(icon(icons::Unplug, 14., p.config))
                    .child(self.tr("core_tab"))
            })
            .when(failure.is_none(), |s| {
                s.child(icon(
                    icons::X,
                    14.,
                    if errors > 0 { p.stop } else { p.muted },
                ))
                .child(errors.to_string())
                .child(icon(
                    icons::TriangleAlert,
                    13.,
                    if warnings > 0 { p.config } else { p.muted },
                ))
                .child(warnings.to_string())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.assist.panel = !this.assist.panel;
                this.debug.points_open = false;
                this.language_menu = false;
                cx.notify();
            }))
    }

    pub(super) fn problem_panel(&self, p: Palette, height: f32, cx: &mut Context<Self>) -> Div {
        let (errors, warnings) = self.assist.counts();
        let count = errors + warnings;
        let detail = if count >= 200 {
            self.tr("problem_limit")
        } else {
            self.tr("problems_hint")
                .replace("{errors}", &errors.to_string())
                .replace("{warnings}", &warnings.to_string())
        };
        let header = row()
            .px(px(13.))
            .h(px(34.))
            .gap(px(9.))
            .flex_shrink_0()
            .child(
                div()
                    .text_color(p.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.tr("problems")),
            )
            .child(div().min_w_0().truncate().text_color(p.muted).child(detail))
            .child(div().flex_1())
            .when_some(
                self.assist.status.as_ref().and_then(|v| v.as_ref().ok()),
                |s, id| {
                    s.child(div().text_color(p.muted).child(format!(
                        "{}  {}",
                        self.tr("core_tab"),
                        id
                    )))
                },
            )
            .child(
                tool_button(
                    "problem-next",
                    icons::ArrowDownToLine,
                    self.shortcut_hint("next_problem", cx),
                    false,
                    count > 0,
                    p,
                )
                .on_click(cx.listener(|this, _, w, cx| this.next_problem(&NextProblem, w, cx))),
            )
            .child(
                tool(
                    "reconnect",
                    icons::RefreshCw,
                    self.tr("core_refresh"),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| this.restart_analysis(cx))),
            )
            .child(
                tool(
                    "core-settings",
                    icons::Settings,
                    self.tr("assist_settings"),
                    false,
                    p,
                )
                .on_click(
                    cx.listener(|this, _, w, cx| this.open_settings(settings::Page::Core, w, cx)),
                ),
            )
            .child(
                tool(
                    "hide-problems",
                    icons::X,
                    self.tr("close_problems"),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.assist.panel = false;
                    cx.notify();
                })),
            );
        let mut list = div()
            .id("problem-list")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .pb(px(5.));
        if count == 0 {
            let key = match &self.assist.status {
                Some(Err(fault)) => fault.key(),
                _ if !self.prefs.assistance => "assist_off",
                _ if self.assist.checking => "checking",
                _ => "no_problems",
            };
            list = list.child(
                div()
                    .px(px(14.))
                    .py(px(9.))
                    .text_color(p.muted)
                    .child(self.tr(key)),
            );
        }
        for (idx, (path, issue)) in self
            .assist
            .issues
            .iter()
            .flat_map(|(path, items)| items.iter().map(move |d| (path, d)))
            .enumerate()
        {
            let path = path.clone();
            let range = issue.range;
            let error = issue.severity == Some(DiagnosticSeverity::ERROR);
            let color = if error { p.stop } else { p.config };
            let code = match &issue.code {
                Some(NumberOrString::String(s)) => s.clone(),
                Some(NumberOrString::Number(n)) => n.to_string(),
                None => String::new(),
            };
            let display_path = path
                .strip_prefix(&self.root)
                .unwrap_or(&path)
                .to_string_lossy();
            let location = format!(
                "{}  ·  {}",
                display_path,
                range.start.line.saturating_add(1)
            );
            let hint = issue.message.clone();
            list = list.child(
                row()
                    .id(("problem", idx))
                    .px(px(14.))
                    .gap(px(9.))
                    .h(px(27.))
                    .w_full()
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hovered))
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(icon(
                        if error {
                            icons::X
                        } else {
                            icons::TriangleAlert
                        },
                        14.,
                        color,
                    ))
                    .child(div().min_w(px(55.)).text_color(color).child(code))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(issue.message.replace(['\r', '\n'], " ")),
                    )
                    .child(
                        div()
                            .max_w(relative(0.36))
                            .truncate()
                            .text_color(p.muted)
                            .child(location),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.jump(&path, range, w, cx))),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h(px(height))
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(p.line)
            .bg(p.panel)
            .text_size(px(12.))
            .child(header)
            .child(list)
    }
}
