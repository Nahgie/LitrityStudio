//! Position both overlays from the same caret geometry and page through
//! exactly the rows on screen. No text shaping outside the visible rows.
use super::*;
use lsp_types::{CompletionItem, CompletionItemKind as Kind};

const ROW: f32 = 26.;
const ROWS: usize = 8;
const FOOTER: f32 = 34.;
// Room for both Korean and English actions with Tab and Enter badges.
const TWO_ACTIONS: f32 = 296.;
const WITH_NAVIGATION: f32 = TWO_ACTIONS + 80.;
const CHROME: f32 = 10. + FOOTER;
const GAP: f32 = 5.;
pub(super) const HINT: f32 = 36.;

#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub left: Pixels,
    pub right: Pixels,
    pub caret: Point<Pixels>,
    pub hint_y: Option<Pixels>,
    menu_y: Pixels,
    rows: usize,
}

impl Placement {
    pub fn align(&self, x: Pixels, width: Pixels) -> Pixels {
        x.min(self.right - width).max(self.left)
    }

    fn new(
        bounds: Bounds<Pixels>,
        caret: Point<Pixels>,
        line: Pixels,
        count: usize,
        hint: bool,
    ) -> Self {
        let y = caret.y;
        let next = y + line;
        let below = bounds.bottom() - next - px(GAP);
        let above = y - bounds.top() - px(GAP);
        let count = count.min(ROWS);
        let wanted = px(CHROME + count as f32 * ROW);
        let up = below < wanted && above > below;
        let (room, opposite) = if up { (above, below) } else { (below, above) };
        // At the last/first line a signature may no longer fit opposite the
        // list. Stack it beyond the list, leaving the entire caret line clear.
        let stack = hint && opposite < px(HINT) && room >= px(CHROME + ROW + GAP + HINT);
        let reserve = if stack { HINT + GAP } else { 0. };
        let rows = (((f32::from(room) - reserve - CHROME) / ROW) as usize)
            .max(1)
            .min(count);
        let height = px(CHROME + rows as f32 * ROW);
        let menu_y = if up {
            y - px(GAP) - height
        } else {
            next + px(GAP)
        };
        let hint_y = if !hint {
            None
        } else if count == 0 {
            if above >= px(HINT) {
                Some(y - px(GAP + HINT))
            } else {
                (below >= px(HINT)).then_some(next + px(GAP))
            }
        } else if opposite >= px(HINT) {
            Some(if up {
                next + px(GAP)
            } else {
                y - px(GAP + HINT)
            })
        } else if stack {
            Some(if up {
                menu_y - px(GAP + HINT)
            } else {
                menu_y + height + px(GAP)
            })
        } else {
            None
        };
        Self {
            left: bounds.left(),
            right: bounds.right(),
            caret,
            hint_y,
            menu_y,
            rows,
        }
    }
}

pub(super) fn placement(
    editor: &EditorState,
    w: &Window,
    count: usize,
    hint: bool,
) -> Option<Placement> {
    let geometry = editor.prepaint_caret_geometry()?;
    let mut caret = geometry.cursor_bounds().origin;
    caret.y += geometry.scroll_offset().y;
    let input = geometry.input_bounds();
    if caret.y < input.top() - px(2.)
        || caret.y >= input.bottom()
        || caret.x < input.left() - px(2.)
        || caret.x > input.right() + px(2.)
    {
        return None;
    }
    let viewport = w.viewport_size();
    let mut bounds = Bounds::from_corners(
        point(input.left().max(px(8.)), input.top().max(px(8.))),
        point(
            input.right().min(viewport.width - px(8.)),
            input.bottom().min(viewport.height - px(8.)),
        ),
    );
    let line = geometry.line_height();
    // A docked console can leave the editor shorter than the two overlays.
    // Only then let them extend into the rest of the workspace.
    if bounds.size.height < line + px(2. * (CHROME + 3. * ROW + GAP)) {
        bounds.origin.y = px(40.);
        bounds.size.height = viewport.height - px(70.);
    }
    if bounds.size.width < px(WITH_NAVIGATION) {
        bounds.origin.x = px(8.);
        bounds.size.width = viewport.width - px(16.);
    }
    Some(Placement::new(bounds, caret, line, count, hint))
}

fn glyph(item: &CompletionItem, p: Palette) -> Icon {
    let (shape, color) = match item.kind {
        Some(Kind::METHOD | Kind::FUNCTION) => (icons::Braces, p.config),
        Some(Kind::CLASS | Kind::INTERFACE | Kind::STRUCT | Kind::ENUM | Kind::TYPE_PARAMETER) => {
            (icons::Type, p.accent)
        }
        Some(Kind::MODULE) => (icons::Boxes, p.config),
        Some(Kind::KEYWORD) => (icons::CodeXml, p.folder),
        Some(Kind::FIELD | Kind::PROPERTY) => (icons::Layers, p.folder),
        Some(Kind::CONSTANT | Kind::ENUM_MEMBER) => (icons::Lock, p.config),
        _ => (icons::Variable, p.accent),
    };
    icon(shape, 15., color)
}

fn detail(item: &CompletionItem) -> &str {
    let example = assist::completion_example(item);
    if !example.is_empty() {
        return example
            .strip_prefix(&item.label)
            .unwrap_or(example)
            .trim_start();
    }
    let raw = item
        .detail
        .as_deref()
        .and_then(|s| s.lines().next())
        .unwrap_or("")
        .trim();
    let label = item.label.as_str();
    if assist::callable(item)
        && let Some(i) = raw.find('(')
    {
        if let Some((start, _)) = raw[..i]
            .match_indices('<')
            .find(|(at, _)| raw[..*at].trim_end().ends_with(label))
        {
            return &raw[start..];
        }
        return &raw[i..];
    }
    let text = raw
        .strip_prefix(label)
        .and_then(|tail| tail.trim_start().strip_prefix(':'))
        .map(str::trim)
        .unwrap_or(raw);
    if text == label { "" } else { text }
}

fn extra_overloads(item: &CompletionItem) -> usize {
    if assist::callable(item) {
        item.detail
            .as_deref()
            .map_or(0, |s| s.lines().skip(1).count())
    } else {
        0
    }
}

// Reserve a stable width across keyboard and wheel navigation, without
// shaping or cloning a whole result set on every keystroke.
fn columns(value: &str) -> usize {
    value
        .chars()
        .take(56)
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

fn list_width(items: &[CompletionItem], available: Pixels, expands: bool) -> Pixels {
    let mut width: f32 = match (expands, items.len() > 1) {
        (true, true) => WITH_NAVIGATION,
        (true, false) => TWO_ACTIONS,
        (false, true) => 216.,
        (false, false) => 184.,
    };
    for item in items.iter().take(64) {
        let badge = if extra_overloads(item) > 0 { 36. } else { 0. };
        let text = columns(&item.label) as f32 * 8. + columns(detail(item)) as f32 * 7.5 + badge;
        width = width.max(54. + text);
        if width >= 432. {
            return px(432.).min(available);
        }
    }
    px(((width / 8.).ceil() * 8.).min(432.)).min(available)
}

// Mouse wheels report lines. Touchpads can deliver dozens of sub-row
// events per gesture. Keep the remainder until a whole row has passed.
fn scroll_rows(remainder: &mut f32, dy: f32) -> isize {
    if !dy.is_finite() || dy == 0. {
        return 0;
    }
    if dy.signum() != remainder.signum() {
        *remainder = 0.;
    }
    *remainder += dy;
    let rows = (*remainder / ROW).trunc();
    *remainder -= rows * ROW;
    -(rows.clamp(-8., 8.) as isize)
}

struct Actions {
    index: usize,
    count: usize,
    revision: u64,
    plain: Option<&'static str>,
    tab: bool,
}

impl Studio {
    fn choice_placement(&self, editor: &EditorState, w: &Window) -> Option<Placement> {
        placement(
            editor,
            w,
            editor.completion_items().items.len(),
            self.assist.help().is_some(),
        )
    }

    pub(super) fn navigate_choice(
        &mut self,
        direction: isize,
        page: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.current.and_then(|i| self.tabs.get(i)) else {
            return;
        };
        let rows = self
            .choice_placement(tab.editor.read(cx), w)
            .map_or(ROWS, |p| p.rows);
        self.move_choice(
            if page {
                direction * rows as isize
            } else {
                direction
            },
            rows,
            !page,
            w,
            cx,
        );
    }

    fn choice_actions(&self, actions: Actions, p: Palette, cx: &mut Context<Self>) -> Div {
        let Actions {
            index,
            count,
            revision,
            plain,
            tab,
        } = actions;
        let button = |id: &'static str,
                      key: Option<&'static str>,
                      accept,
                      primary,
                      cx: &mut Context<Self>| {
            let title = self.tr(id);
            let hint = key.map_or_else(|| title.clone(), |key| format!("{title}   {key}"));
            row()
                .id(id)
                .role(Role::Button)
                .aria_label(hint.clone())
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .cursor_pointer()
                .flex_shrink_0()
                .gap(px(6.))
                .px(px(7.))
                .h(px(25.))
                .rounded(px(5.))
                .when(primary, |s| s.bg(p.selected).text_color(p.accent))
                .hover(move |s| s.bg(p.hovered).text_color(p.text))
                .child(title)
                .when_some(key, |s, key| {
                    s.child(
                        div()
                            .px(px(4.))
                            .rounded(px(3.))
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.line)
                            .text_color(p.muted)
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .child(key),
                    )
                })
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.commit_suggestion(accept, w, cx);
                }))
        };
        let nav = |forward: bool, cx: &mut Context<Self>| {
            let id = if forward {
                "suggest_next"
            } else {
                "suggest_previous"
            };
            let hint = self.tr(id);
            row()
                .id(id)
                .role(Role::Button)
                .aria_label(hint.clone())
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .size(px(22.))
                .flex_shrink_0()
                .justify_center()
                .cursor_pointer()
                .rounded(px(4.))
                .hover(move |s| s.bg(p.hovered))
                .child(
                    icon(icons::ChevronDown, 14., p.text)
                        .when(!forward, |i| i.rotate(radians(std::f32::consts::PI))),
                )
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.navigate_choice(if forward { 1 } else { -1 }, false, w, cx)
                }))
        };
        let close = self.tr("close");
        row()
            .w_full()
            .h(px(FOOTER))
            .pt(px(4.))
            .gap(px(3.))
            .border_t_1()
            .border_color(p.line)
            .text_size(px(12.))
            .child(button(
                if plain.is_some() {
                    "suggest_expand"
                } else {
                    "suggest_insert"
                },
                tab.then_some("Tab"),
                assist::Accept::Click { revision, index },
                true,
                cx,
            ))
            .when_some(plain, |s, key| {
                s.child(button(
                    key,
                    (key == "suggest_keyword" && !self.assist.soft_choice()).then_some("Enter"),
                    assist::Accept::Plain { revision, index },
                    false,
                    cx,
                ))
            })
            .child(div().flex_1())
            .when(count > 1, |s| {
                s.child(
                    row()
                        .flex_shrink_0()
                        .child(nav(false, cx))
                        .child(
                            div()
                                .min_w(px(31.))
                                .text_center()
                                .text_color(p.muted)
                                .text_size(px(11.))
                                .child(format!("{}/{}", index + 1, count)),
                        )
                        .child(nav(true, cx)),
                )
            })
            .child(
                row()
                    .id("dismiss-choices")
                    .role(Role::Button)
                    .aria_label(close.clone())
                    .tooltip(move |w, cx| Tooltip::new(format!("{close}   Esc")).build(w, cx))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(23.))
                    .rounded(px(4.))
                    .justify_center()
                    .hover(move |s| s.bg(p.hovered))
                    .child(icon(icons::X, 13., p.muted))
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                    .on_click(cx.listener(|s, _, w, cx| s.close_choices(w, cx))),
            )
    }

    pub(super) fn suggestion_panel(
        &self,
        p: Palette,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.language_menu
            || self.assist.tools_open
            || self.debug.points_open
            || self.debug.inspector.targets.is_some()
        {
            return None;
        }
        let tab = self.choice_editor(w, cx)?;
        let wheel = w.use_keyed_state("choice-wheel", cx, |_, _| 0.0f32);
        let editor = tab.read(cx);
        let menu = editor.completion_items();
        let place = self.choice_placement(editor, w)?;
        let rows = place.rows;
        // Reserve both actions for every row that can be reached without
        // changing the query. Moving the selection keeps controls in place.
        let expands = menu
            .items
            .iter()
            .any(|item| self.assist.expands(item, editor));
        let width = list_width(&menu.items, place.right - place.left, expands);
        let start = menu
            .trigger_start_offset
            .filter(|&at| at != editor.cursor())
            .and_then(|at| editor.range_to_bounds(&(at..at)))
            .filter(|b| {
                b.left() <= place.caret.x
                    && b.top() < place.caret.y + px(10.)
                    && b.bottom() > place.caret.y
            })
            .map_or(place.caret.x, |b| b.left());
        let origin = point(place.align(start - px(35.), width), place.menu_y);
        let (selected, range) = self.assist.visible_choices(&menu.items, rows);
        let revision = menu.revision();
        let active = &menu.items[selected];
        let actions = Actions {
            index: selected,
            count: menu.items.len(),
            revision,
            plain: self.assist.expands(active, editor).then_some(
                if active.kind == Some(Kind::KEYWORD) {
                    "suggest_keyword"
                } else {
                    "suggest_name"
                },
            ),
            tab: self.assist.tab_accepts(editor),
        };
        let mut list = div()
            .id("choices")
            .role(Role::ListBox)
            .aria_label(self.tr("complete"))
            .relative()
            .flex()
            .flex_col()
            .w_full();
        let family = Theme::global(cx).mono_font_family.clone();
        for index in range.clone() {
            let item = &menu.items[index];
            let current = index == selected;
            let soft = current && self.assist.soft_choice();
            let info = detail(item);
            let extra = extra_overloads(item);
            let signature = item
                .detail
                .as_deref()
                .filter(|s| assist::callable(item) && s.contains(&item.label));
            let full = if let Some(signature) = signature {
                signature.to_owned()
            } else if info.is_empty() {
                item.label.clone()
            } else if assist::callable(item) && info.starts_with(['(', '<']) {
                format!("{}{info}", item.label)
            } else {
                format!("{}  {info}", item.label)
            };
            let truncated = columns(&full) as f32 * 8. + 48. > f32::from(width);
            let long_name =
                !info.is_empty() && columns(&item.label) as f32 * 8. > f32::from(width) * 0.65;
            let mut entry = row()
                .id(("suggestion", index))
                .role(Role::ListBoxOption)
                .aria_label(full.clone())
                .aria_selected(current && !soft)
                .h(px(ROW))
                .px(px(6.))
                .gap(px(8.))
                .rounded(px(5.))
                .border_1()
                .border_color(transparent_black())
                .cursor_pointer()
                .when(soft, |s| s.border_color(p.slider))
                .when(current && !soft, |s| {
                    s.bg(p.mode).text_color(p.on_mode).border_color(p.mode_edge)
                })
                .when(!current || soft, |s| s.hover(move |s| s.bg(p.hovered)))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.commit_suggestion(assist::Accept::Click { revision, index }, w, cx);
                }))
                .child(glyph(item, p));
            // Short labels such as i32 fit in the visible row even at one
            // full em per character. Avoid an extra flex box and text
            // truncation pass for each one. Keep the same hit target and
            // accessibility information as for detailed items.
            if info.is_empty()
                && extra == 0
                && menu.query.is_empty()
                && item.label.is_ascii()
                && item.label.len() <= 12
                && width >= px(48. + 13. * item.label.len() as f32)
            {
                list = list.child(
                    entry
                        .font_family(family.clone())
                        .overflow_hidden()
                        .child(item.label.clone()),
                );
                continue;
            }
            let label = if menu.query.is_empty() {
                item.label.clone().into_any_element()
            } else {
                let matches = assist::completion_match_ranges(&menu.query, &item.label);
                StyledText::new(item.label.clone())
                    .with_highlights(matches.into_iter().map(|r| {
                        (
                            r,
                            HighlightStyle {
                                color: Some(p.accent),
                                font_weight: Some(FontWeight::BOLD),
                                ..Default::default()
                            },
                        )
                    }))
                    .into_any_element()
            };
            entry = entry
                .child(
                    div()
                        .min_w_0()
                        .max_w(if info.is_empty() {
                            width - px(47.)
                        } else {
                            width * 0.65
                        })
                        .flex_shrink_0()
                        .truncate()
                        .font_family(family.clone())
                        .child(label),
                )
                .when(!info.is_empty(), |s| {
                    s.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(family.clone())
                            .text_size(px(12.))
                            .text_color(if current && !soft { p.on_mode } else { p.muted })
                            .child(info.replace("->", "→")),
                    )
                })
                .when(extra > 0, |s| {
                    s.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if current && !soft {
                                p.on_mode
                            } else {
                                p.accent
                            })
                            .child(format!("+{extra}")),
                    )
                });
            if signature.is_some() || truncated || long_name {
                entry = entry.tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx));
            }
            list = list.child(entry);
        }
        if menu.items.len() > rows {
            let track = rows as f32 * ROW;
            let thumb = (track * rows as f32 / menu.items.len() as f32).max(10.);
            let offset = (track - thumb) * range.start as f32 / (menu.items.len() - rows) as f32;
            list = list.child(
                div()
                    .absolute()
                    .right(px(-3.))
                    .top(px(offset))
                    .w(px(3.))
                    .h(px(thumb))
                    .rounded_full()
                    .bg(p.slider),
            );
        }
        let panel = div()
            .id("suggestions")
            .occlude()
            .flex()
            .flex_col()
            .w(width)
            .p(px(4.))
            .bg(p.panel)
            .border_1()
            .border_color(p.line)
            .rounded(px(9.))
            .shadow_md()
            .text_size(px(13.))
            .text_color(p.text)
            .whitespace_nowrap()
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_scroll(cx.listener(move |s, ev: &ScrollEvent, w, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(ROW)).y);
                let delta = wheel.update(cx, |sum, _| scroll_rows(sum, dy));
                if delta != 0 {
                    s.move_choice(delta, rows, false, w, cx);
                }
                cx.stop_propagation();
            }))
            .child(list)
            .child(self.choice_actions(actions, p, cx));
        Some(
            deferred(
                anchored()
                    .position(origin)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHROME, HINT, Placement, ROW, ROWS, detail, extra_overloads, list_width, scroll_rows,
    };
    use gpui_kit::{Bounds, point, px, size};
    use lsp_types::CompletionItem;

    #[test]
    fn callable_detail_keeps_specialized_type_arguments_and_overload_count() {
        let item = CompletionItem {
            label: "pick".into(),
            kind: Some(lsp_types::CompletionItemKind::FUNCTION),
            detail: Some("fn pick<i32>(v: i32) -> i32\nfn pick(v: string) -> string".into()),
            ..Default::default()
        };
        assert_eq!(detail(&item), "<i32>(v: i32) -> i32");
        assert_eq!(extra_overloads(&item), 1);
    }

    #[test]
    fn first_middle_and_last_lines_leave_text_and_signature_visible() {
        let area = Bounds::new(point(px(30.), px(60.)), size(px(440.), px(350.)));
        for y in [60., 78., 200., 315., 385.] {
            for count in [1, 5, 32] {
                let place = Placement::new(area, point(px(465.), px(y)), px(24.), count, true);
                let start = place.menu_y;
                let end = start + px(CHROME + ROW * place.rows as f32);
                let tip = place.hint_y.unwrap();
                assert!(start >= area.top() && end <= area.bottom());
                assert!(tip >= area.top() && tip + px(HINT) <= area.bottom());
                assert!(tip + px(HINT) < start || tip > end);
                assert!(start > px(y + 24.) || end < px(y));
                assert!(tip > px(y + 24.) || tip + px(HINT) < px(y));
                assert_eq!(place.align(px(465.), px(192.)), px(278.));
                assert!((1..=ROWS.min(count)).contains(&place.rows));
            }
        }
    }

    #[test]
    fn short_lists_stay_compact_and_trackpad_deltas_accumulate() {
        let mut item = CompletionItem {
            label: "i32".into(),
            ..Default::default()
        };
        assert!(list_width(std::slice::from_ref(&item), px(720.), false) < px(220.));
        assert!(list_width(std::slice::from_ref(&item), px(720.), true) >= px(296.));
        assert!(list_width(&[item.clone(), item.clone()], px(720.), true) >= px(376.));
        item.label = "긴이름".repeat(26);
        assert_eq!(list_width(&[item], px(348.), false), px(348.));
        let mut sum = 0.;
        assert_eq!(scroll_rows(&mut sum, -1.), 0);
        assert_eq!(scroll_rows(&mut sum, -25.), 1);
        assert_eq!(scroll_rows(&mut sum, -12.), 0);
        assert_eq!(scroll_rows(&mut sum, 24.), 0);
        assert_eq!(scroll_rows(&mut sum, 2.), -1);
        assert_eq!(scroll_rows(&mut sum, ROW * 3.), -3);
    }
}
