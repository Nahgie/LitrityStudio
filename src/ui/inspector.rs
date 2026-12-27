use super::*;
use crate::debug_ui::{Edit, Inspector};
use crate::debugger::Local;
use gpui_kit::component::input::Input;

struct ValueRow {
    key: String,
    name: String,
    depth: usize,
    value: Option<Local>,
    watch: Option<usize>,
    error: Option<String>,
    more: Option<usize>,
}

fn flatten(state: &Inspector, rows: &mut Vec<ValueRow>, item: ValueRow) {
    let depth = item.depth;
    let key = item.key.clone();
    let expanded =
        state.expanded.contains(&key) && item.value.as_ref().is_some_and(|v| v.count > 0);
    rows.push(item);
    if !expanded {
        return;
    }
    let Some(view) = state.results.get(&key) else {
        return;
    };
    let Ok(value) = &view.value else { return };
    for child in &view.children {
        let sep = if child.name.starts_with('[') { "" } else { "." };
        let nested = ValueRow {
            key: format!("{key}{sep}{}", child.name),
            name: child.name.clone(),
            depth: depth + 1,
            value: Some(child.clone()),
            watch: None,
            error: None,
            more: None,
        };
        flatten(state, rows, nested);
    }
    if view.children.len() < value.count {
        rows.push(ValueRow {
            key,
            name: String::new(),
            depth: depth + 1,
            value: None,
            watch: None,
            error: view.limited.then(|| "snapshot".to_owned()),
            more: (!view.limited).then_some(view.children.len()),
        });
    }
}

impl Studio {
    fn value_rows(&self) -> Vec<ValueRow> {
        let state = &self.debug.inspector;
        let mut rows = Vec::new();
        if state.watch_mode {
            for (index, expr) in state.watches.iter().enumerate() {
                let result = state.results.get(expr).map(|v| v.value.as_ref());
                flatten(
                    state,
                    &mut rows,
                    ValueRow {
                        key: expr.clone(),
                        name: expr.clone(),
                        depth: 0,
                        value: result.and_then(Result::ok).cloned(),
                        watch: Some(index),
                        error: result.and_then(Result::err).cloned(),
                        more: None,
                    },
                );
            }
        } else if let Some(frame) = self.debug.frames.get(self.debug.selected) {
            for local in &frame.locals {
                flatten(
                    state,
                    &mut rows,
                    ValueRow {
                        key: local.name.clone(),
                        name: local.name.clone(),
                        depth: 0,
                        value: Some(local.clone()),
                        watch: None,
                        error: None,
                        more: None,
                    },
                );
            }
        }
        rows
    }

    pub(super) fn variables_panel(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.debug.inspector;
        let tabs = [
            (false, icons::Variable, "locals"),
            (true, icons::Eye, "watch"),
        ];
        let header = row()
            .h(px(34.))
            .flex_shrink_0()
            .gap(px(4.))
            .px(px(8.))
            .children(tabs.into_iter().map(|(watch, glyph, label)| {
                let current = watch == state.watch_mode;
                let color = if current { p.accent } else { p.muted };
                row()
                    .id(label)
                    .h(px(24.))
                    .px(px(7.))
                    .gap(px(5.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(color)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(current, |s| s.bg(p.selected))
                    .when(!current, |s| s.hover(move |s| s.bg(p.hovered)))
                    .child(icon(glyph, 14., color))
                    .child(self.tr(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.debug.inspector.watch_mode = watch;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(
                tool("add-watch", icons::Plus, self.tr("add_watch"), false, p).on_click(
                    cx.listener(|this, _, w, cx| this.edit_expression(Edit::Watch(None), w, cx)),
                ),
            );
        let rows = self.value_rows();
        let body = div()
            .id("variables")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(6.))
            .when(rows.is_empty(), |s| {
                s.child(
                    div()
                        .px(px(13.))
                        .pt(px(6.))
                        .text_color(p.muted)
                        .child(self.tr(if state.watch_mode {
                            "empty_watch"
                        } else {
                            "empty_locals"
                        })),
                )
            })
            .children(rows.into_iter().enumerate().map(|(ix, item)| {
                let key = item.key;
                let expanded = state.expanded.contains(&key);
                let expandable = item.value.as_ref().is_some_and(|v| v.count > 0);
                let kind = item
                    .value
                    .as_ref()
                    .map(|v| v.kind.clone())
                    .unwrap_or_default();
                let issue = item.error.is_some();
                let display = if let Some(err) = item.error {
                    self.expression_error(&err)
                } else if let Some(value) = item.value {
                    value.value
                } else if state.loading(&key) {
                    "…".into()
                } else {
                    "—".into()
                };
                let detail = format!("{key}   {kind}   {display}");
                let base = row()
                    .id(("item", ix))
                    .w_full()
                    .h(px(26.))
                    .gap(px(6.))
                    .pr(px(8.))
                    .pl(px(10. + item.depth.min(10) as f32 * 13.))
                    .hover(move |s| s.bg(p.hovered));
                if let Some(start) = item.more {
                    return base
                        .cursor_pointer()
                        .text_color(p.accent)
                        .text_size(px(12.))
                        .child(self.tr("load_more").replace("{index}", &start.to_string()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.inspect(key.clone(), start, cx)),
                        );
                }
                base.tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                    .when(expandable, |s| {
                        s.cursor_pointer().on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_value(key.clone(), cx)),
                        )
                    })
                    .child(div().w(px(13.)).flex_shrink_0().when(expandable, |s| {
                        s.child(icon(
                            if expanded {
                                icons::ChevronDown
                            } else {
                                icons::ChevronRight
                            },
                            13.,
                            p.muted,
                        ))
                    }))
                    .when(!item.name.is_empty(), |s| {
                        s.child(
                            div()
                                .w(relative(if item.watch.is_some() { 0.37 } else { 0.29 }))
                                .truncate()
                                .child(item.name),
                        )
                    })
                    .when(!issue, |s| {
                        s.child(
                            div()
                                .w(relative(0.20))
                                .truncate()
                                .text_color(p.muted)
                                .text_size(px(12.))
                                .child(kind),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if issue { p.config } else { p.accent })
                            .font_family(Theme::global(cx).mono_font_family.clone())
                            .child(display),
                    )
                    .when_some(item.watch, |s, index| {
                        let edit = self.tr("edit_watch");
                        let remove = self.tr("remove_watch");
                        s.child(
                            row()
                                .id(("edit-watch", index))
                                .size(px(21.))
                                .justify_center()
                                .cursor_pointer()
                                .child(icon(icons::Pencil, 12., p.muted))
                                .tooltip(move |w, cx| Tooltip::new(edit.clone()).build(w, cx))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    cx.stop_propagation();
                                    this.edit_expression(Edit::Watch(Some(index)), w, cx)
                                })),
                        )
                        .child(
                            row()
                                .id(("remove-watch", index))
                                .size(px(21.))
                                .justify_center()
                                .cursor_pointer()
                                .child(icon(icons::X, 14., p.muted))
                                .tooltip(move |w, cx| Tooltip::new(remove.clone()).build(w, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_watch(index, cx)
                                })),
                        )
                    })
            }));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(body)
    }

    pub(super) fn threads_panel(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.debug.inspector;
        let tasks = row()
            .id("tasks")
            .w_full()
            .gap(px(4.))
            .px(px(8.))
            .h(px(30.))
            .overflow_x_scroll()
            .children(state.threads.iter().copied().map(|(id, worker)| {
                let current = state.task == id;
                let live = state.stopped == id;
                let label = self
                    .tr("task_worker")
                    .replace("{id}", &id.to_string())
                    .replace("{thread}", &worker.to_string());
                let hint = self.tr(if live {
                    "active_thread"
                } else {
                    "snapshot_thread"
                });
                row()
                    .id(("thread", id))
                    .flex_shrink_0()
                    .h(px(23.))
                    .gap(px(4.))
                    .px(px(7.))
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .text_color(if current { p.accent } else { p.muted })
                    .when(current, |s| s.bg(p.selected))
                    .when(!current, |s| s.bg(p.hovered))
                    .when(live, |s| s.child(icon(icons::CircleDot, 10., p.config)))
                    .child(label)
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_task(id, cx)))
            }));
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .pb(px(4.))
            .child(tasks)
            .when(state.threads_limited, |s| {
                s.child(
                    div()
                        .px(px(10.))
                        .text_size(px(11.))
                        .text_color(p.config)
                        .child(self.tr("task_limit")),
                )
            })
            .when(state.task != state.stopped, |s| {
                s.child(
                    div()
                        .px(px(10.))
                        .text_size(px(11.))
                        .text_color(p.config)
                        .child(self.tr("snapshot_thread")),
                )
            })
    }

    pub(super) fn expression_panel(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let editor = self.debug.inspector.prompt.as_ref().unwrap();
        let (title, hint) = match &editor.edit {
            Edit::Condition(path, line) => (
                format!("{}   ·   {}  {}", self.tr("condition"), name(path), line),
                "condition_hint",
            ),
            Edit::Watch(index) => (
                self.tr(if index.is_some() {
                    "edit_watch"
                } else {
                    "add_watch"
                }),
                "watch_hint",
            ),
        };
        div()
            .id("expression-prompt")
            .absolute()
            .top(px(57.))
            .left(relative(0.25))
            .w(relative(0.50))
            .occlude()
            .bg(p.panel)
            .shadow_lg()
            .border_1()
            .border_color(p.line)
            .rounded(px(10.))
            .p(px(15.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                row()
                    .gap(px(9.))
                    .child(icon(icons::Braces, 16., p.accent))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        tool("cancel-expression", icons::X, self.tr("cancel"), false, p)
                            .on_click(cx.listener(|this, _, w, cx| this.close_expression(w, cx))),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&editor.input)))
                    .child(
                        row()
                            .id("save-expression")
                            .px(px(14.))
                            .h(px(31.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(p.accent)
                            .text_color(p.on_accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.tr("apply"))
                            .on_click(cx.listener(|this, _, w, cx| this.apply_expression(w, cx))),
                    ),
            )
            .child(
                div()
                    .text_color(p.muted)
                    .text_size(px(12.))
                    .child(self.tr(hint)),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_expression(w, cx)
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, w, cx| this.close_expression(w, cx)))
    }

    pub(super) fn attach_panel(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let list = self.debug.inspector.targets.as_deref().unwrap_or_default();
        let waiting = self.debug.status == "starting_host";
        div()
            .id("process-menu")
            .absolute()
            .top(px(44.))
            .right(px(22.))
            .w(px(355.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .occlude()
            .bg(p.panel)
            .rounded(px(10.))
            .shadow_lg()
            .p(px(9.))
            .border_1()
            .border_color(p.line)
            .child(
                row()
                    .px(px(7.))
                    .h(px(35.))
                    .gap(px(7.))
                    .child(icon(icons::Plug, 15., p.accent))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .child(self.tr("attach")),
                    )
                    .child(
                        tool(
                            "refresh-hosts",
                            icons::RefreshCw,
                            self.tr("refresh"),
                            false,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.process_menu(cx))),
                    ),
            )
            .when(list.is_empty() && !waiting, |s| {
                s.child(
                    div()
                        .p(px(10.))
                        .text_color(p.muted)
                        .child(self.tr("no_process")),
                )
            })
            .children(list.iter().cloned().map(|process| {
                let target = process.target.display_name();
                row()
                    .id(("attach", process.pid as usize))
                    .h(px(35.))
                    .w_full()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .px(px(9.))
                    .gap(px(8.))
                    .hover(move |s| s.bg(p.hovered))
                    .child(div().text_color(p.accent).child(target))
                    .child(div().flex_1().truncate().child(name(&process.project)))
                    .child(
                        div()
                            .text_color(p.muted)
                            .child(format!("PID {}", process.pid)),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.begin_debug(Action::Continue, Some(process.clone()), false, w, cx)
                    }))
            }))
            .child(
                row()
                    .id("launch-host")
                    .mt(px(7.))
                    .gap(px(8.))
                    .bg(p.selected)
                    .text_color(p.accent)
                    .h(px(35.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .child(icon(icons::Play, 14., p.accent))
                    .child(self.tr(if waiting {
                        "starting_host"
                    } else {
                        "launch_host"
                    }))
                    .when(!waiting, |s| {
                        s.cursor_pointer().on_click(cx.listener(|this, _, w, cx| {
                            this.begin_debug(Action::Continue, None, true, w, cx)
                        }))
                    }),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.debug.inspector.targets = None;
                cx.notify();
            }))
    }
}
