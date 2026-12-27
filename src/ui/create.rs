use super::*;
use crate::debugger::Target;
use crate::project::{Dialog, Kind};
use gpui_kit::component::input::Input;

impl Studio {
    pub(super) fn new_items(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        row()
            .gap(px(5.))
            .px(px(9.))
            .pb(px(7.))
            .flex_shrink_0()
            .children(
                [
                    ("new_file", icons::FilePlus, Kind::File),
                    ("new_project", icons::FolderPlus, Kind::Project),
                ]
                .into_iter()
                .map(|(key, glyph, kind)| {
                    let hint = self.shortcut_hint(key, cx);
                    row()
                        .id(key)
                        .flex_1()
                        .min_w_0()
                        .h(px(29.))
                        .gap(px(5.))
                        .justify_center()
                        .bg(p.hovered)
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .text_color(p.text)
                        .role(Role::Button)
                        .aria_label(self.tr(key))
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.mode).text_color(p.on_mode))
                        .child(icon(glyph, 14., p.muted))
                        .child(div().truncate().child(self.tr(key)))
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.create_dialog(kind, w, cx)),
                        )
                }),
            )
    }

    pub(super) fn project_row(
        &self,
        project: &project::Project,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let path = project.file.clone();
        let text = name(&path);
        let hint = self.tr("project_open_manifest");
        let config = project.details.as_ref().map(|_| {
            format!(
                "{} · {}",
                self.tr(self.debug.profile.label()),
                self.debug.target.display_name()
            )
        });
        let enabled = !self.debug.active();
        row()
            .px(px(9.))
            .pb(px(5.))
            .gap(px(4.))
            .flex_shrink_0()
            .child(
                row()
                    .id("manifest")
                    .gap(px(7.))
                    .px(px(5.))
                    .h(px(42.))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .rounded(px(6.))
                    .hover(move |s| s.bg(p.hovered))
                    .role(Role::Button)
                    .aria_label(hint.clone())
                    .child(icon(icons::Boxes, 16., p.mode_edge))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .text_size(px(12.))
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(text))
                            .when_some(config, |s, mode| {
                                s.child(div().text_color(p.muted).truncate().child(mode))
                            }),
                    )
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, w, cx| this.open(&path, w, cx))),
            )
            .child(
                tool_button(
                    "build-project",
                    icons::Hammer,
                    self.shortcut_hint("build_project", cx),
                    false,
                    enabled,
                    p,
                )
                .role(Role::Button)
                .aria_label(self.tr("build_project"))
                .when(enabled, |s| {
                    s.on_click(cx.listener(|this, _, w, cx| this.build_project(w, cx)))
                }),
            )
    }

    fn project_choices(
        &self,
        d: &Dialog,
        profile: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let (label, captions, second) = if profile {
            (
                "project_config",
                ["project_debug", "project_release"].map(|key| self.tr(key)),
                d.release,
            )
        } else {
            (
                "project_target",
                [Target::Vm, Target::Native].map(|target| target.display_name().to_owned()),
                d.target == Target::Native,
            )
        };
        row()
            .gap(px(8.))
            .child(div().flex_1().truncate().child(self.tr(label)))
            .child(
                row()
                    .id(("project-options", profile as usize))
                    .role(Role::RadioGroup)
                    .aria_label(self.tr(label))
                    .track_focus(if profile {
                        &d.profile_focus
                    } else {
                        &d.target_focus
                    })
                    .border_1()
                    .border_color(p.hovered)
                    .focus_visible(move |s| s.border_color(p.mode_edge))
                    .rounded(px(7.))
                    .bg(p.hovered)
                    .p(px(2.))
                    .gap(px(2.))
                    .children(captions.into_iter().enumerate().map(|(index, caption)| {
                        let right = index == 1;
                        choice(
                            row().id(("project-choice", profile as usize * 2 + index)),
                            second == right,
                            p,
                        )
                        .aria_label(caption.clone())
                        .w(px(97.))
                        .h(px(28.))
                        .gap(px(5.))
                        .px(px(9.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .child(div().truncate().child(caption))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(d) = &mut this.creation {
                                d.choose(profile, right);
                                d.input.focus_handle(cx).focus(w, cx);
                                cx.notify();
                            }
                        }))
                    })),
            )
    }

    pub(super) fn creation_modal(
        &self,
        d: &Dialog,
        p: Palette,
        size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let project = d.kind == Kind::Project;
        let title = self.tr(if project { "new_project" } else { "new_file" });
        let compact = size.height < px(505.);
        let location =
            crate::debugger::source_path(&d.base).unwrap_or_else(|_| d.base.display().to_string());
        let tip = location.clone();
        let location = if let Ok(relative) = d.base.strip_prefix(&self.root) {
            let mut base = name(&self.root);
            for part in relative {
                base.push('/');
                base.push_str(&part.to_string_lossy());
            }
            base
        } else {
            location
        };
        // Keep the actual destination visible. The tooltip retains the full path.
        let mut width = 0usize;
        let mut cut = 0;
        for (index, ch) in location.char_indices().rev() {
            width += if ch.is_ascii() { 1 } else { 2 };
            if width > 34 {
                cut = index + ch.len_utf8();
                break;
            }
        }
        let location = if cut > 0 {
            format!("…{}", &location[cut..])
        } else {
            location
        };
        let label = |key: &str| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted)
                .child(self.tr(key))
        };
        let field = if project { "project_name" } else { "file_name" };
        let name = d.input.read(cx).value();
        let save_path = if project && !name.is_empty() {
            let stem = name.strip_suffix(".litsproj").unwrap_or(&name);
            format!("{stem}/{stem}.litsproj")
        } else {
            String::new()
        };
        let mut body = div()
            .id("create-body")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(if compact { 7. } else { 12. }))
            .px(px(20.))
            .py(px(9.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .flex_shrink_0()
                    .child(label(field))
                    .child(Input::new(&d.input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .flex_shrink_0()
                    .child(label(if project {
                        "project_location"
                    } else {
                        "file_location"
                    }))
                    .child(
                        row()
                            .id("choose-location")
                            .track_focus(&d.location_focus)
                            .border_1()
                            .border_color(p.hovered)
                            .focus_visible(move |s| s.border_color(p.mode_edge))
                            .cursor_pointer()
                            .gap(px(8.))
                            .h(px(33.))
                            .rounded(px(6.))
                            .role(Role::Button)
                            .aria_label(self.tr("change_location"))
                            .px(px(9.))
                            .bg(p.hovered)
                            .hover(move |s| s.bg(p.selected))
                            .child(icon(icons::FolderOpen, 15., p.mode_edge))
                            .child(div().min_w_0().flex_1().truncate().child(location))
                            .child(
                                div()
                                    .text_color(p.accent)
                                    .text_size(px(12.))
                                    .child(self.tr("change_location")),
                            )
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .on_click(cx.listener(|this, _, w, cx| this.pick_location(w, cx))),
                    ),
            );
        if project {
            body = body
                .child(self.project_choices(d, false, p, cx).flex_shrink_0())
                .child(self.project_choices(d, true, p, cx).flex_shrink_0());
        }
        let note = div()
            .flex_shrink_0()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(p.muted);
        body = body.child(if let Some(err) = d.error.clone() {
            note.text_color(p.stop).child(err)
        } else if !save_path.is_empty() {
            note.truncate()
                .child(format!("{save_path}   ·   src/main.lits"))
        } else {
            note.child(self.tr(if project {
                "create_project_help"
            } else {
                "create_file_help"
            }))
        });
        let button = |key: &'static str| {
            row()
                .id(key)
                .track_focus(if key == "cancel" {
                    &d.cancel_focus
                } else {
                    &d.create_focus
                })
                .border_1()
                .border_color(p.panel)
                .focus_visible(move |s| s.border_color(p.mode_edge))
                .h(px(31.))
                .rounded(px(6.))
                .px(px(17.))
                .role(Role::Button)
                .aria_label(self.tr(key))
                .cursor_pointer()
                .font_weight(FontWeight::MEDIUM)
                .child(self.tr(key))
        };
        div()
            .id("create-modal")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x060c158c))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(13.))
                    .bg(p.panel)
                    .shadow_lg()
                    .border_1()
                    .border_color(p.line)
                    .w(px(464.))
                    .max_w(relative(0.95))
                    .max_h(relative(0.94))
                    .id("creation-card")
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .child(
                        row()
                            .px(px(20.))
                            .gap(px(9.))
                            .h(px(if compact { 38. } else { 50. }))
                            .flex_shrink_0()
                            .child(icon(
                                if project {
                                    icons::FolderPlus
                                } else {
                                    icons::FilePlus
                                },
                                18.,
                                p.accent,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                tool("cancel-create", icons::X, self.tr("close"), false, p)
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.cancel_creation(w, cx)),
                                    ),
                            ),
                    )
                    .child(body)
                    .child(
                        row()
                            .px(px(20.))
                            .h(px(if compact { 47. } else { 61. }))
                            .flex_shrink_0()
                            .gap(px(9.))
                            .justify_end()
                            .child(button("cancel").bg(p.hovered).on_click(
                                cx.listener(|this, _, w, cx| this.cancel_creation(w, cx)),
                            ))
                            .child(
                                button("create_item")
                                    .bg(p.accent)
                                    .text_color(p.on_accent)
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.submit_creation(w, cx)),
                                    ),
                            ),
                    ),
            )
    }
}
