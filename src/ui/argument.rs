use super::*;

// Keep the call name, active parameter and result visible when a long list
// of parameters cannot fit on one line. Hover still exposes the full text.
fn context(before: &str, after: &str, shorten: bool) -> (String, String) {
    let mut prefix = before.to_owned();
    let mut suffix = after.replace("->", "→");
    if shorten {
        if let Some((name, args)) = before.split_once('(')
            && !args.trim().is_empty()
        {
            prefix = format!("{name}(…, ");
        }
        if let Some((args, result)) = suffix.rsplit_once(')')
            && !args.trim().is_empty()
        {
            suffix = format!(", …){result}");
        }
    }
    (prefix, suffix)
}

impl Studio {
    pub(super) fn argument_hint(
        &self,
        p: Palette,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tip = self.assist.help()?;
        if self.settings.is_some()
            || self.creation.is_some()
            || self.assist.tools_open
            || self.confirming
            || self.debug.inspector.prompt.is_some()
            || self.debug.inspector.targets.is_some()
            || self.language_menu
            || self.debug.points_open
        {
            return None;
        }
        let tab = &self.tabs[self.current?];
        let editor = tab.editor.read(cx);
        if editor.is_composing()
            || !tab.editor.focus_handle(cx).is_focused(w)
            || editor.hover_popover().is_some()
        {
            return None;
        }
        let count = self
            .choice_editor(w, cx)
            .map_or(0, |_| editor.completion_items().items.len());
        let place = suggestions::placement(editor, w, count, true)?;
        let y = place.hint_y?;
        let width = (place.right - place.left).min(px(730.));
        let signature = tip.choices.get(tip.selected)?;
        let full = signature.label.clone();
        let overloads = tip.choices.len() > 1;
        let chrome = if overloads { 134. } else { 60. };
        let mut card = row()
            .id("parameter-info")
            .occlude()
            .max_w(width)
            .h(px(suggestions::HINT))
            .px(px(9.))
            .gap(px(7.))
            .bg(p.panel)
            .border_1()
            .border_color(p.mode_edge)
            .rounded(px(7.))
            .shadow_md()
            .text_size(px(13.))
            .text_color(p.text)
            .whitespace_nowrap()
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx));
        if overloads {
            let hint = self.shortcut_hint("parameters", cx);
            card = card.child(
                row()
                    .id("next-overload")
                    .role(Role::Button)
                    .aria_label(hint.clone())
                    .flex_shrink_0()
                    .gap(px(3.))
                    .rounded(px(4.))
                    .px(px(5.))
                    .h(px(23.))
                    .bg(p.hovered)
                    .text_size(px(12.))
                    .text_color(p.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.mode).text_color(p.on_mode))
                    .child(format!("{}/{}", tip.selected + 1, tip.choices.len()))
                    .child(icon(icons::ChevronRight, 13., p.muted))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.assist.next_overload();
                        cx.notify();
                    })),
            );
        }
        let mut label = row()
            .min_w_0()
            .overflow_hidden()
            .font_family(Theme::global(cx).mono_font_family.clone());
        let estimated = px(signature.label.chars().take(96).count() as f32 * 8. + chrome);
        let mut lead = chrome - 49.;
        if let Some(active) = signature.highlight.as_ref() {
            let (background, foreground, edge) = if overloads && !tip.resolved {
                (p.hovered, p.text, p.muted)
            } else {
                (p.mode, p.on_mode, p.mode_edge)
            };
            let (before, after) = context(
                &signature.label[..active.start],
                &signature.label[active.end..],
                estimated > width,
            );
            lead += (before.chars().count() as f32 * 8.).min(210.);
            label = label
                .child(div().min_w_0().truncate().child(before))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w((width - px(chrome)) * 0.73)
                        .truncate()
                        .px(px(3.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .rounded(px(3.))
                        .bg(background)
                        .text_color(foreground)
                        .border_b_2()
                        .border_color(edge)
                        .child(signature.label[active.clone()].to_owned()),
                )
                .child(div().min_w_0().truncate().child(after));
        } else {
            label = label.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(signature.label.replace("->", "→")),
            );
        }
        let close = self.tr("close");
        card = card.child(label).child(
            row()
                .id("dismiss-parameters")
                .role(Role::Button)
                .aria_label(close.clone())
                .tooltip(move |w, cx| Tooltip::new(close.clone()).build(w, cx))
                .flex_shrink_0()
                .size(px(22.))
                .justify_center()
                .cursor_pointer()
                .rounded(px(4.))
                .hover(move |s| s.bg(p.hovered))
                .child(icon(icons::X, 13., p.muted))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(|s, _, _, cx| {
                    s.assist.close_signature();
                    cx.notify();
                })),
        );
        let x = place.align(place.caret.x - px(lead), width.min(estimated));
        Some(
            deferred(
                anchored()
                    .position(point(x, y))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::context;
    #[test]
    fn short_signature_keeps_the_call_and_result() {
        let prefix = "fn read(source: string, index: i32, ";
        let suffix = ", exact: bool) -> i32";
        assert_eq!(
            context(prefix, suffix, true),
            ("fn read(…, ".into(), ", …) → i32".into())
        );
        assert_eq!(
            context("fn read(", ") -> i32", true),
            ("fn read(".into(), ") → i32".into())
        );
    }
}
