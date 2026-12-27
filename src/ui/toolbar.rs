use super::*;
use crate::debugger::Target;
use crate::project::{Profile, Selection};
use gpui_kit::component::{
    Sizable,
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
};

fn abbreviate(text: &str, units: usize) -> String {
    let mut used = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        let width = if ch.is_ascii() { 1 } else { 2 };
        if used + width + usize::from(iter.peek().is_some()) > units {
            return format!("{}…", &text[..i]);
        }
        used += width;
    }
    text.to_owned()
}

impl Studio {
    pub(super) fn native_profile_button(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let profiles = &self.prefs.native_commands;
        let auto = self.tr("command_automatic");
        let current = profiles
            .selected()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| auto.clone());
        let active = profiles.active;
        let mut title = format!("{} · {}", self.tr("command_profiles"), current);
        if let Some(profile) = profiles.selected() {
            let mode = self.selection().profile;
            title.push_str(&format!(" · {}", self.tr(mode.label())));
            if profile.line(mode).trim().is_empty() {
                title.push_str(&format!(" · {auto}"));
            }
        }
        let caption = if compact && active.is_none() {
            self.tr("command_auto_short")
        } else {
            abbreviate(&current, if compact { 7 } else { 13 })
        };

        let manage = self.tr("command_manage");
        let editor = cx.weak_entity();
        Button::new("native-build-profile")
            .small()
            .w(px(if compact { 78. } else { 124. }))
            .h(px(27.))
            .label(caption)
            .accessibility_label(title.clone())
            .tooltip(title)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(owner) = editor.upgrade() else {
                    return menu;
                };
                let profiles = &owner.read(cx).prefs.native_commands;
                let entries = &profiles.entries;
                // GPUI enables automatic scrolling above 20 items, but
                // intermediate lists can already overflow a small window.
                menu = menu.min_w(px(192.)).scrollable(entries.len() > 5);
                let owner = editor.clone();
                menu = menu.item(
                    PopupMenuItem::new(auto.clone())
                        .checked(active.is_none())
                        .on_click(move |_, _, cx| {
                            let _ = owner
                                .update(cx, |studio, cx| studio.select_native_profile(None, cx));
                        }),
                );
                if !entries.is_empty() {
                    menu = menu.separator();
                }
                for profile in entries {
                    let id = profile.id;
                    let name = &profile.name;
                    let owner = editor.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(active == Some(id))
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |studio, cx| {
                                    studio.select_native_profile(Some(id), cx)
                                });
                            }),
                    );
                }
                let owner = editor.clone();
                menu.separator()
                    .item(
                        PopupMenuItem::new(manage.clone()).on_click(move |_, window, cx| {
                            let owner = owner.clone();
                            window.defer(cx, move |w, cx| {
                                let _ = owner.update(cx, |studio, cx| {
                                    studio.open_settings(settings::Page::Build, w, cx)
                                });
                            });
                        }),
                    )
            })
    }

    pub(super) fn mode_button(
        &self,
        profile: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let choice = self.selection();
        let defaults = self.project.as_ref().and_then(project::Project::defaults);
        let modes = if profile {
            [Profile::Debug, Profile::Release].map(|p| Selection {
                profile: p,
                ..choice
            })
        } else {
            [Target::Vm, Target::Native].map(|target| Selection { target, ..choice })
        };
        let label = |option: Selection| {
            if profile {
                self.tr(option.profile.label())
            } else {
                option.target.display_name().to_owned()
            }
        };
        let current = label(choice);
        let items = modes.map(|option| (label(option), option));
        let key = if profile {
            "project_config"
        } else {
            "project_target"
        };
        let hint = format!("{}  ·  {}", self.tr(key), current);
        let reset = self.tr("profile_defaults");
        let editor = cx.weak_entity();
        let select = move |mode: Selection, cx: &mut App| {
            let _ = editor.update(cx, |studio, cx| studio.choose_mode(mode, cx));
        };
        Button::new(key)
            .small()
            .w(px(if compact && profile { 92. } else { 97. }))
            .h(px(27.))
            .label(current)
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(167.));
                for (label, mode) in &items {
                    let mode = *mode;
                    let select = select.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(choice == mode)
                            .on_click(move |_, _, cx| select(mode, cx)),
                    );
                }
                if let Some(mode) = defaults
                    && mode != choice
                {
                    let select = select.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(reset.clone())
                            .on_click(move |_, _, cx| select(mode, cx)),
                    );
                }
                menu
            })
    }

    pub(super) fn run_button(
        &self,
        compact: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hint = self.shortcut_hint("run_no_debug", cx);
        row()
            .id("run-without-debugging")
            .role(Role::Button)
            .aria_label(self.tr("run_no_debug"))
            .gap(px(5.))
            .px(px(if compact { 7. } else { 10. }))
            .h(px(27.))
            .rounded(px(6.))
            .bg(p.accent)
            .text_color(p.on_accent)
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .child(icon(icons::Play, 14., p.on_accent))
            .when(!compact, |s| {
                s.child(div().max_w(px(70.)).truncate().child(self.tr("run_label")))
            })
            .on_click(cx.listener(|this, _, w, cx| this.run_without_debugging(w, cx)))
    }

    pub(super) fn active_mode(&self, p: Palette) -> Div {
        let mode = self.debug.attached_mode.unwrap_or_else(|| self.selection());
        row()
            .h(px(26.))
            .px(px(8.))
            .gap(px(6.))
            .rounded(px(5.))
            .bg(p.mode)
            .border_1()
            .border_color(p.mode_edge)
            .text_size(px(12.))
            .text_color(p.on_mode)
            .child(icon(icons::Check, 13., p.on_mode))
            .child(div().max_w(px(188.)).truncate().child(format!(
                "{} · {}",
                self.tr(mode.profile.label()),
                mode.target.display_name()
            )))
    }
}
