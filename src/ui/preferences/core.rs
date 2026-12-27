use super::*;
use crate::core_tools::{Fault, Tools};

impl Studio {
    pub(super) fn pick_core(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tr("core_pick").into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = selection.await
                && let Some(path) = paths.into_iter().next()
            {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let tools = Tools::selected(&path)?;
                        if path.to_str().is_none() {
                            return Err(Fault::Invalid);
                        }
                        Ok((path, tools))
                    })
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if !this.settings.as_ref().is_some_and(|d| d.page == Page::Core) {
                        return;
                    }
                    match result {
                        Ok((path, tools)) => this.mutate_settings(
                            |d| {
                                d.change(|p| p.core = Some(path));
                                d.selected = Ok(tools);
                            },
                            cx,
                        ),
                        Err(e) => {
                            let message = this.tr(e.key());
                            this.mutate_settings(|d| d.error = Some(message), cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn core_options(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let path = d
            .draft
            .core
            .as_deref()
            .or_else(|| {
                d.automatic.as_ref().ok().and_then(|t| {
                    if t.single {
                        t.engine.parent()
                    } else {
                        t.build.as_deref()
                    }
                })
            })
            .and_then(|s| crate::debugger::source_path(s).ok())
            .unwrap_or_else(|| self.tr("core_auto"));
        let caption = path.clone();
        let path = if path.chars().count() > 36 {
            format!(
                "…{}",
                path.chars()
                    .rev()
                    .take(34)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>()
            )
        } else {
            path
        };
        let button = |id: &'static str, active: bool| {
            row()
                .id(id)
                .rounded(px(5.))
                .h(px(30.))
                .px(px(11.))
                .gap(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .role(Role::RadioButton)
                .aria_label(self.tr(id))
                .aria_toggled(if active {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .bg(if active { p.mode } else { p.hovered })
                .border_1()
                .border_color(if active { p.mode_edge } else { p.hovered })
                .text_color(if active { p.on_mode } else { p.text })
                .when(!active, |s| s.hover(move |s| s.bg(p.line)))
                .child(icon(
                    if active {
                        icons::Check
                    } else if id == "core_pick" {
                        icons::FolderOpen
                    } else {
                        icons::RefreshCw
                    },
                    14.,
                    if active { p.on_mode } else { p.muted },
                ))
                .child(self.tr(id))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(11.))
            .child(
                row()
                    .gap(px(8.))
                    .child(label(self.tr("assistance"), p))
                    .child(div().flex_1())
                    .child(
                        toggle(
                            "enable-assistance",
                            d.draft.assistance,
                            p,
                            self.switch_label(d.draft.assistance),
                            self.tr("assistance"),
                            &d.switch_focus,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mutate_settings(|d| d.change(|p| p.assistance = !p.assistance), cx)
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .child(self.tr("assist_help")),
            )
            .child(
                div()
                    .mt(px(5.))
                    .border_t_1()
                    .border_color(p.line)
                    .pt(px(13.))
                    .child(label(self.tr("core_dir"), p)),
            )
            .child(
                div()
                    .id("core-folder")
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .tooltip(move |w, cx| Tooltip::new(caption.clone()).build(w, cx))
                    .child(path),
            )
            .child(
                row()
                    .gap(px(7.))
                    .child(
                        button("core_auto", d.draft.core.is_none()).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.mutate_settings(
                                    |d| {
                                        d.change(|p| p.core = None);
                                        d.selected = d.automatic.clone();
                                    },
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        button("core_pick", d.draft.core.is_some())
                            .on_click(cx.listener(|this, _, w, cx| this.pick_core(w, cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .child(self.tr("core_help")),
            )
    }

    pub(super) fn core_preview(&self, d: &Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let connected = self
            .assist
            .status
            .as_ref()
            .filter(|_| d.draft.core == self.prefs.core);
        let (identity, description, color) = match &d.selected {
            Ok(t)
                if t.single
                    && let Some(status) = connected =>
            {
                match status {
                    Ok(id) => (
                        self.tr("core_build").replace("{id}", id),
                        self.tr("core_connected"),
                        p.accent,
                    ),
                    Err(fault) => (self.tr("core_version"), self.tr(fault.key()), p.config),
                }
            }
            Ok(t) => {
                let key = match (t.analysis, t.debugger) {
                    _ if t.single => "core_single",
                    (true, true) => "core_connected",
                    (true, false) => "core_analysis_only",
                    _ => "core_legacy",
                };
                (
                    self.tr("core_build").replace("{id}", t.label()),
                    self.tr(key),
                    if t.analysis { p.accent } else { p.config },
                )
            }
            Err(e) => (self.tr("core_version"), self.tr(e.key()), p.config),
        };
        let enabled = d.draft.assistance && d.selected.as_ref().is_ok_and(|t| t.analysis);
        let keys = [
            "complete",
            "list_members",
            "parameters",
            "quick_info",
            "definition",
            "next_problem",
        ]
        .map(|k| (self.tr(k), d.draft.display_key(k, cx)));
        let family = Theme::global(cx).mono_font_family.clone();
        let mut body = div()
            .id("core-preview")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .gap(px(8.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(icons::Layers, 17., color))
                    .child(identity),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .text_color(color)
                    .child(description),
            )
            .when(d.draft.core != self.prefs.core, |s| {
                s.child(
                    div()
                        .mt(px(4.))
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(self.tr("core_debug")),
                )
            });
        if enabled {
            body = body
                .child(
                    row()
                        .mt(px(10.))
                        .rounded(px(7.))
                        .bg(p.canvas)
                        .border_1()
                        .border_color(p.line)
                        .px(px(12.))
                        .h(px(46.))
                        .font_family(family)
                        .text_size(px(14.))
                        .child(div().text_color(p.folder).child("io."))
                        .child(div().child("pr"))
                        .child(div().text_color(p.accent).child("intln").with_animation(
                            ("core-complete", d.revision),
                            Animation::new(Duration::from_millis(650)),
                            move |v, t| {
                                #[cfg(test)]
                                crate::frame_probe::sample_frame(t);
                                v.opacity(((t - 0.35) * 2.5).clamp(0., 1.))
                            },
                        ))
                        .child(div().text_color(p.muted).child(r#"("Litrity");"#)),
                )
                .child(
                    div()
                        .mt(px(10.))
                        .children(keys.into_iter().map(|(name, key)| {
                            row()
                                .h(px(27.))
                                .text_size(px(12.))
                                .text_color(p.muted)
                                .gap(px(6.))
                                .child(div().flex_1().min_w_0().truncate().child(name))
                                .child(
                                    div()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(p.line)
                                        .bg(p.canvas)
                                        .text_color(p.text)
                                        .child(key),
                                )
                        })),
                );
        } else if !d.draft.assistance {
            body = body.child(
                div()
                    .mt(px(18.))
                    .text_color(p.muted)
                    .child(self.tr("assist_off")),
            );
        }
        div()
            .flex()
            .flex_col()
            .h_full()
            .gap(px(14.))
            .child(label(self.tr("core_version"), p))
            .child(body)
    }
}
