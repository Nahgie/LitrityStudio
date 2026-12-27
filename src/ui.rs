mod argument;
mod assistant;
mod create;
mod debug;
mod inspector;
mod preferences;
mod problems;
mod suggestions;
mod toolbar;

use super::*;
use crate::debugger::Action;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    assets::IconName,
    component::{
        Icon,
        input::{Editor, GutterStyle},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
};

#[derive(Clone, Copy)]
struct Palette {
    chrome: Hsla,
    on_accent: Hsla,
    stop: Hsla,
    panel: Hsla,
    canvas: Hsla,
    line: Hsla,
    text: Hsla,
    muted: Hsla,
    accent: Hsla,
    hovered: Hsla,
    selected: Hsla,
    mode: Hsla,
    on_mode: Hsla,
    mode_edge: Hsla,
    slider: Hsla,
    slider_thumb: Hsla,
    knob: Hsla,
    folder: Hsla,
    config: Hsla,
}

impl Palette {
    fn new(dark: bool, cx: &App) -> Self {
        let theme = Theme::global(cx);
        Self::with_canvas(
            dark,
            theme
                .highlight_theme
                .style
                .editor_background
                .unwrap_or_else(|| theme.input_background()),
        )
    }

    fn with_canvas(dark: bool, canvas: Hsla) -> Self {
        let color = |night, day| Hsla::from(rgb(if dark { night } else { day }));
        Self {
            chrome: color(0x191e25, 0xf0f4f6),
            on_accent: color(0x102824, 0xffffff),
            stop: color(0xff7985, 0xc5384d),
            panel: color(0x1d232a, 0xf6f8fa),
            canvas,
            line: color(0x333b44, 0xdde4e9),
            text: color(0xe5ebf0, 0x202b35),
            muted: color(0xa0abb8, 0x526475),
            accent: color(0x76dcc5, 0x007665),
            hovered: color(0x2b353f, 0xe7edf0),
            selected: color(0x21423f, 0xd9eee9),
            mode: color(0x244a6a, 0xdceafa),
            on_mode: color(0xd6e9fc, 0x244766),
            mode_edge: color(0x83b3dc, 0x426f92),
            slider: color(0x4e7fa7, 0x728ba4),
            slider_thumb: color(0xd6e9fc, 0x193451),
            knob: color(0x192b3d, 0xeef6fd),
            folder: color(0x89b0de, 0x4576a3),
            config: color(0xe0ae71, 0x95531c),
        }
    }
}

fn icon(glyph: IconName, size: f32, color: Hsla) -> Icon {
    Icon::new(glyph)
        .size(px(size))
        .text_color(color)
        .flex_shrink_0()
}

// The fixed check slot prevents the other target from moving on selection.
fn choice(item: Stateful<Div>, selected: bool, p: Palette) -> Stateful<Div> {
    item.role(Role::RadioButton)
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .border_1()
        .border_color(if selected { p.mode_edge } else { p.hovered })
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if selected { p.on_mode } else { p.muted })
        .when(selected, |s| s.bg(p.mode))
        .child(
            row()
                .w(px(13.))
                .flex_shrink_0()
                .when(selected, |s| s.child(icon(icons::Check, 13., p.on_mode))),
        )
}

fn file_icon(path: &Path, palette: Palette) -> Icon {
    let (glyph, color) = match language(path) {
        "Litrity" => (icons::CodeXml, palette.accent),
        "TOML" | "JSON" => (icons::Braces, palette.config),
        "Markdown" => (icons::BookOpen, palette.folder),
        _ => (icons::FileText, palette.muted),
    };
    icon(glyph, 15., color)
}

fn row() -> Div {
    div().flex().flex_row().items_center()
}

// GPUI marks the whole title bar as draggable. Exclude just the controls
// from the platform's caption hit test, keeping the gaps available for drag.
fn title_control<T: InteractiveElement>(control: T) -> T {
    control
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

fn tool(id: &'static str, glyph: IconName, hint: String, large: bool, p: Palette) -> Stateful<Div> {
    tool_button(id, glyph, hint, large, true, p)
}

fn tool_button(
    id: &'static str,
    glyph: IconName,
    hint: String,
    large: bool,
    enabled: bool,
    p: Palette,
) -> Stateful<Div> {
    let side = if large { 40. } else { 27. };
    row()
        .id(id)
        .size(px(side))
        .justify_center()
        .rounded(px(5.))
        .text_color(p.muted)
        .when(enabled, |s| {
            s.cursor_pointer()
                .hover(move |s| s.bg(p.hovered).text_color(p.text))
        })
        .when(!enabled, |s| s.opacity(0.36))
        .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        .child(Icon::new(glyph).size(px(if large { 21. } else { 16. })))
}

// The status bar counts a tab up to the next stop, including after an
// indent becomes real text. Keep language-service positions independent.
pub(super) fn status_position(editor: &EditorState, width: usize) -> (usize, usize) {
    use gpui_kit::component::input::RopeExt;
    let width = width.max(1);
    let text = editor.text();
    let at = editor.cursor();
    let point = text.offset_to_point(at);
    let mut column = 0;
    for chunk in text.slice(at - point.column..at).chunks() {
        let mut parts = chunk.split('\t');
        column += parts.next().unwrap_or_default().chars().count();
        for part in parts {
            column += width - column % width + part.chars().count();
        }
    }
    (point.row + 1, column + editor.virtual_indent_columns() + 1)
}

impl Studio {
    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        cx.notify();
    }

    fn title_bar(&self, p: Palette, width: Pixels, cx: &mut Context<Self>) -> TitleBar {
        // Reserve room for all three selectors even while the project
        // is in VM mode. Switching drivers must not move the window controls.
        let compact = width < px(if self.project.is_some() { 1110. } else { 980. });
        let narrow = width < px(820.);
        // Linux client-side decorations can occupy both sides of the
        // viewport. Drop just the decorative marks at minimum width.
        let show_brand = !cfg!(target_os = "linux") || width >= px(752.);
        let divider = || div().h(px(18.)).w(px(1.)).bg(p.line);
        let brand = row()
            .gap(px(9.))
            .flex_shrink_0()
            .child(
                row()
                    .size(px(25.))
                    .justify_center()
                    .bg(p.accent)
                    .rounded(px(7.))
                    .child(icon(icons::Layers, 17., p.on_accent)),
            )
            .when(!compact, |s| {
                s.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Litrity Studio"),
                )
            });
        let controls = self.debug_controls(p, compact, cx);
        let theme_key = if self.prefs.dark { "light" } else { "dark" };
        let theme = tool(
            "theme",
            if self.prefs.dark {
                icons::Sun
            } else {
                icons::Moon
            },
            format!(
                "{}   {}",
                self.tr(theme_key),
                self.prefs.display_key("toggle_theme", cx)
            ),
            false,
            p,
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx)));
        let files = tool(
            "explorer",
            icons::PanelLeft,
            self.shortcut_hint("toggle_explorer", cx),
            false,
            p,
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));
        TitleBar::new()
            .h(px(45.))
            .bg(p.chrome)
            .border_b_1()
            .border_color(p.line)
            .on_close_window(cx.listener(|this, _, w, cx| this.request_close(None, w, cx)))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(if narrow { 6. } else { 12. }))
                    .px(px(if narrow { 4. } else { 8. }))
                    .when(show_brand, |s| s.child(brand).child(divider()))
                    .child(title_control(files))
                    .child(
                        // Don't let a long folder name widen the title bar
                        // beyond the available space for the system buttons.
                        div()
                            .w(px(0.))
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(p.muted)
                            .when(!narrow, |s| s.child(name(&self.root))),
                    )
                    .child(title_control(controls))
                    .child(div().flex_1().min_w_0())
                    .child(title_control(theme))
                    .child(title_control(
                        tool(
                            "settings",
                            icons::Settings,
                            self.shortcut_hint("settings", cx),
                            false,
                            p,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.open_settings(settings::Page::Space, w, cx)
                        })),
                    ))
                    .when(show_brand, |s| s.child(divider())),
            )
    }

    fn explorer_tools(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let header = row()
            .h(px(42.))
            .px(px(14.))
            .flex_shrink_0()
            .justify_between()
            .text_size(px(12.))
            .text_color(p.muted)
            .font_weight(FontWeight::MEDIUM)
            .child(self.tr("explorer"))
            .child(div().flex_1())
            .child(
                tool(
                    "open-file",
                    icons::FileSearch,
                    self.tr("open_source_project"),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, w, cx| this.pick(false, w, cx))),
            )
            .child(
                tool(
                    "open-folder",
                    icons::FolderOpen,
                    self.tr("open_folder"),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, w, cx| this.pick(true, w, cx))),
            )
            .child(
                tool("reload", icons::RefreshCw, self.tr("refresh"), false, p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.reload_project();
                        this.refresh(cx);
                        this.schedule_analysis(true, cx);
                    }),
                ),
            );
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_shrink_0()
            .child(header)
            .child(self.new_items(p, cx))
    }

    fn explorer(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let tools = if let Some(title) = &self.idle_title {
            title
                .read(cx)
                .tools
                .clone()
                .cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(42. + 29. + 7.))
                        .flex_shrink_0(),
                )
                .into_any_element()
        } else {
            self.explorer_tools(p, cx).into_any_element()
        };
        let root_open = self.expanded.contains(&self.root);
        let root = row()
            .id("project")
            .h(px(32.))
            .gap(px(6.))
            .px(px(9.))
            .cursor_pointer()
            .hover(move |s| s.bg(p.hovered))
            .font_weight(FontWeight::SEMIBOLD)
            .child(icon(
                if root_open {
                    icons::ChevronDown
                } else {
                    icons::ChevronRight
                },
                15.,
                p.muted,
            ))
            .child(div().truncate().child(name(&self.root)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_dir(this.root.clone(), cx)));
        let items = uniform_list(
            "project-tree",
            self.tree.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.tree_row(ix, p, cx)).collect()
            }),
        );
        div()
            .flex()
            .flex_col()
            .w(px(214.))
            .h_full()
            .flex_shrink_0()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.line)
            .child(tools)
            .when_some(self.project.as_ref(), |s, project| {
                s.child(self.project_row(project, p, cx))
            })
            .child(root.flex_shrink_0())
            .child(items.flex_1().min_h_0().w_full())
    }

    fn tree_row(&self, ix: usize, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let entry = &self.tree[ix];
        let active = self.current.map(|i| &self.tabs[i].doc.path);
        let path = entry.path.clone();
        let folder = entry.folder;
        let expanded = self.expanded.contains(&path);
        let selected = active == Some(&path);
        let dirty = self.tabs.iter().any(|t| t.dirty && t.doc.path == path);
        row()
            .id(("entry", ix))
            .h(px(31.))
            .w_full()
            .gap(px(7.))
            .pr(px(10.))
            .pl(px(12. + 16. * entry.depth as f32))
            .cursor_pointer()
            .when(selected, |s| s.bg(p.selected))
            .when(!selected, |s| s.hover(move |s| s.bg(p.hovered)))
            .when(folder, |s| {
                s.child(icon(
                    if expanded {
                        icons::ChevronDown
                    } else {
                        icons::ChevronRight
                    },
                    13.,
                    p.muted,
                ))
                .child(icon(
                    if expanded {
                        icons::FolderOpen
                    } else {
                        icons::Folder
                    },
                    15.,
                    p.folder,
                ))
            })
            .when(!folder, |s| {
                s.child(div().w(px(13.))).child(file_icon(&path, p))
            })
            .child(div().flex_1().truncate().child(name(&path)))
            .when(dirty, |s| {
                s.child(div().size(px(6.)).rounded_full().bg(p.accent))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if folder {
                    this.toggle_dir(path.clone(), cx);
                } else if project::is_manifest(&path)
                    && path.parent() == Some(this.root.as_path())
                    && !this.debug.active()
                {
                    if this
                        .project
                        .as_ref()
                        .is_none_or(|project| project.file != path)
                    {
                        this.select_project(project::Project::open(path.clone()));
                        this.refresh(cx);
                    }
                    this.open(&path, window, cx);
                } else {
                    this.open(&path, window, cx);
                }
            }))
    }

    fn tab_bar(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let active = self.current == Some(ix);
            let label = name(&tab.doc.path);
            let hint = tab
                .doc
                .path
                .strip_prefix(&self.root)
                .unwrap_or(&tab.doc.path)
                .to_string_lossy()
                .into_owned();
            let close = row()
                .id(("close", ix))
                .size(px(19.))
                .justify_center()
                .cursor_pointer()
                .rounded(px(4.))
                .hover(move |s| s.bg(p.hovered))
                .when(tab.dirty, |s| {
                    s.child(div().size(px(8.)).rounded_full().bg(p.accent))
                })
                .when(!tab.dirty, |s| s.child(icon(icons::X, 13., p.muted)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.request_close(Some(ix), window, cx);
                }));
            row()
                .id(("tab", ix))
                .h(px(31.))
                .rounded(px(7.))
                .flex_shrink_0()
                .gap(px(9.))
                .pl(px(14.))
                .pr(px(9.))
                .border_1()
                .border_color(if active { p.mode_edge } else { p.panel })
                .cursor_pointer()
                .text_color(if active { p.text } else { p.muted })
                .when(active, |s| s.bg(p.canvas).font_weight(FontWeight::MEDIUM))
                .when(!active, |s| s.hover(move |s| s.bg(p.hovered)))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .child(file_icon(&tab.doc.path, p))
                .child(div().max_w(px(200.)).truncate().child(label))
                .child(close)
                .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
        });
        row()
            .w_full()
            .flex_shrink_0()
            .h(px(42.))
            .bg(p.panel)
            .border_b_1()
            .border_color(p.line)
            .child(
                row()
                    .id("tabs")
                    .gap(px(4.))
                    .px(px(6.))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(tabs),
            )
            .when_some(self.current, |s, ix| {
                s.child(row().px(px(9.)).child(
                    tool("save", icons::Save, self.tr("save_file"), false, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.save(ix, window, cx);
                        }),
                    ),
                ))
            })
    }

    fn editor_header(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let bars = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(self.tab_bar(p, cx));
        let Some(ix) = self.current else {
            return bars;
        };
        let tab = &self.tabs[ix];
        let mut crumbs = row()
            .h(px(34.))
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(16.))
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(p.muted)
            .child(name(&self.root));
        if let Ok(local) = tab.doc.path.strip_prefix(&self.root) {
            for part in local.parent().into_iter().flat_map(|path| path.iter()) {
                crumbs = crumbs
                    .child(icon(icons::ChevronRight, 12., p.muted))
                    .child(part.to_string_lossy().into_owned());
            }
        }
        let locked = self.debug.debugging() && tab.is_source();
        let crumbs = crumbs
            .child(icon(icons::ChevronRight, 12., p.muted))
            .child(file_icon(&tab.doc.path, p))
            .child(div().truncate().child(name(&tab.doc.path)))
            .child(div().flex_1())
            .when(locked, |s| {
                s.child(icon(icons::Lock, 13., p.muted))
                    .child(self.tr("readonly_debug"))
            })
            .when(
                language(&tab.doc.path) == "Litrity" && self.prefs.assistance,
                |s| s.child(self.assistant_controls(p, cx)),
            )
            .when(language(&tab.doc.path) == "Litrity", |s| {
                s.child(
                    tool(
                        "toggle-breakpoint",
                        icons::CircleDot,
                        self.shortcut_hint("breakpoint", cx),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_breakpoint(None, cx))),
                )
            });
        bars.child(crumbs)
    }

    fn content(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(ix) = self.current else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(18.))
                .child(icon(icons::Layers, 44., p.accent))
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Litrity Studio"),
                )
                .child(
                    row()
                        .id("choose-folder")
                        .gap(px(9.))
                        .cursor_pointer()
                        .text_color(p.accent)
                        .child(icon(icons::FolderOpen, 16., p.accent))
                        .child(self.tr("open_folder"))
                        .on_click(cx.listener(|this, _, window, cx| this.pick(true, window, cx))),
                );
        };
        let tab = &self.tabs[ix];
        let locked = self.debug.debugging() && tab.is_source();
        let lang = self.languages.current().clone();
        let gutter = GutterStyle::default()
            .with_gap(px(19.))
            .with_line_number_color(p.muted)
            .with_active_line_number_color(p.accent)
            .with_line_number_font_size(px(13.));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(p.canvas)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .pl(px(6.))
                    .capture_any_mouse_down(cx.listener(Self::click_gutter))
                    .child(
                        Editor::new(&tab.editor)
                            .readonly(locked)
                            .aria_label(self.tr("editor"))
                            .context_menu(move |menu, _, _| {
                                use gpui_kit::component::input::{
                                    Copy, Cut, Paste, Redo, SelectAll, Undo,
                                };
                                if locked {
                                    return menu
                                        .menu(lang.text("copy"), Box::new(Copy))
                                        .menu(lang.text("select_all"), Box::new(SelectAll));
                                }
                                menu.menu(lang.text("undo"), Box::new(Undo))
                                    .menu(lang.text("redo"), Box::new(Redo))
                                    .separator()
                                    .menu(lang.text("cut"), Box::new(Cut))
                                    .menu(lang.text("copy"), Box::new(Copy))
                                    .menu(lang.text("paste"), Box::new(Paste))
                                    .separator()
                                    .menu(lang.text("select_all"), Box::new(SelectAll))
                            })
                            .gutter_style(gutter)
                            .bordered(false)
                            .appearance(false)
                            .h(relative(1.)),
                    ),
            )
    }

    fn languages_panel(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("languages")
            .absolute()
            .left(px(8.))
            .bottom(px(31.))
            .w(px(213.))
            .max_h(px(300.))
            .overflow_y_scroll()
            .bg(p.panel)
            .text_color(p.text)
            .border_1()
            .border_color(p.line)
            .shadow_lg()
            .rounded(px(8.))
            .p(px(5.))
            .occlude()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .p(px(8.))
                    .child(self.tr("language")),
            )
            .children(self.languages.all.iter().enumerate().map(|(i, lang)| {
                row()
                    .id(("lang", i))
                    .h(px(32.))
                    .px(px(9.))
                    .rounded(px(4.))
                    .justify_between()
                    .cursor_pointer()
                    .when(i == self.languages.index, |s| s.bg(p.selected))
                    .hover(move |s| s.bg(p.hovered))
                    .child(div().truncate().child(lang.text("name")))
                    .when(i == self.languages.index, |s| {
                        s.child(icon(icons::Check, 15., p.accent))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.languages.index = i;
                        this.language_menu = false;
                        this.error = None;
                        gpui_kit::component::set_locale(&this.languages.current().code);
                        this.store_preferences(cx);
                        window.refresh();
                        cx.notify();
                    }))
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.language_menu = false;
                cx.notify();
            }))
    }

    fn status(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        row()
            .h(px(27.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(p.line)
            .gap(px(16.))
            .bg(p.panel)
            .pr(px(14.))
            .text_size(px(12.))
            .text_color(p.muted)
            .pl(px(10.))
            .child(
                row()
                    .id("language")
                    .gap(px(6.))
                    .px(px(5.))
                    .h_full()
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hovered))
                    .child(icon(icons::Languages, 14., p.muted))
                    .child(div().max_w(px(110.)).truncate().child(self.tr("name")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.debug.points_open = false;
                        this.languages.reload(&this.app_dir);
                        gpui_kit::component::set_locale(&this.languages.current().code);
                        if let Some(file) = &this.languages.invalid {
                            this.error = Some(this.tr("bad_translation").replace("{file}", file));
                        }
                        this.language_menu = true;
                        window.refresh();
                        cx.notify();
                    })),
            )
            .child(
                row()
                    .id("breakpoint-info")
                    .gap(px(6.))
                    .h_full()
                    .px(px(5.))
                    .when(self.debug.count() > 0, |s| {
                        s.cursor_pointer()
                            .hover(move |s| s.bg(p.hovered))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.language_menu = false;
                                this.debug.points_open = true;
                                cx.notify();
                            }))
                    })
                    .child(icon(
                        icons::CircleDot,
                        14.,
                        if self.debug.count() > 0 {
                            p.stop
                        } else {
                            p.muted
                        },
                    ))
                    .child(
                        self.tr("breakpoint_count")
                            .replace("{count}", &self.debug.count().to_string()),
                    ),
            )
            .when(
                self.prefs.assistance && self.tabs.iter().any(|t| t.tracked.is_some()),
                |s| s.child(self.problem_status(p, cx)),
            )
            .when(!self.debug.status.is_empty(), |s| {
                s.child(
                    tool(
                        "toggle-debug",
                        icons::PanelBottom,
                        self.tr("toggle_panel"),
                        false,
                        p,
                    )
                    .when(self.debug.panel, |b| b.text_color(p.accent))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.debug.panel = !this.debug.panel || this.assist.panel;
                        this.assist.panel = false;
                        this.focus_input(w, cx);
                        cx.notify();
                    })),
                )
            })
            .child(div().min_w_0().flex_1())
            .when_some(self.current, |s, ix| {
                let tab = &self.tabs[ix];
                let editor = tab.editor.read(cx);
                let (line, column) = status_position(editor, self.prefs.width);
                s.child(
                    self.tr("position")
                        .replace("{line}", &line.to_string())
                        .replace("{column}", &column.to_string()),
                )
                .child(
                    div()
                        .id("indent-settings")
                        .cursor_pointer()
                        .hover(move |s| s.text_color(p.accent))
                        .child(format!(
                            "{} {}",
                            self.tr(if self.prefs.tabs {
                                "indent_tabs"
                            } else {
                                "indent_spaces"
                            }),
                            self.prefs.width
                        ))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.open_settings(settings::Page::Space, w, cx)
                        })),
                )
                .child(
                    div()
                        .id("encoding")
                        .when(tab.doc.needs_bom_removal(), |b| {
                            let hint = self
                                .tr("save_without_bom")
                                .replace("{file}", &name(&tab.doc.path));
                            b.text_color(p.config)
                                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        })
                        .child(if tab.doc.has_bom() {
                            "UTF-8 BOM"
                        } else {
                            "UTF-8"
                        }),
                )
                .child(tab.doc.ending)
                .child(row().gap(px(6.)).child(file_icon(&tab.doc.path, p)).child(
                    match language(&tab.doc.path) {
                        "Plain Text" => self.tr("plain_text"),
                        kind => kind.to_owned(),
                    },
                ))
            })
    }
}

// A caret or suggestion change does not change the launch controls. GPUI
// invalidates the retained layout on window refreshes and geometry changes.
// Keep the same view when a popup changes a profile so that its dismissal
// listener can restore the editor's keyboard focus.
pub(super) struct IdleTitle {
    studio: WeakEntity<Studio>,
    tools: Entity<ExplorerTools>,
    root: PathBuf,
    project: Option<Option<project::Selection>>,
    language: String,
    dark: bool,
}

// The explorer buttons share the title's language, theme and shortcut
// lifetime. The project, tree, dirty marks and selection stay live.
struct ExplorerTools(WeakEntity<Studio>);

impl Render for ExplorerTools {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |studio, cx| {
                let p = Palette::new(studio.prefs.dark, cx);
                studio.explorer_tools(p, cx)
            })
            .unwrap_or_else(|_| div())
    }
}

// The tab strip and path are independent of caret motion and completion
// results. Only retain them while editing ordinary text.
pub(super) struct EditorHeader(WeakEntity<Studio>);

impl Render for EditorHeader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |studio, cx| {
                let p = Palette::new(studio.prefs.dark, cx);
                studio.editor_header(p, cx)
            })
            .unwrap_or_else(|_| div())
    }
}

impl Render for IdleTitle {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.studio
            .update(cx, |studio, cx| {
                let p = Palette::new(studio.prefs.dark, cx);
                studio.title_bar(p, w.viewport_size().width, cx)
            })
            .unwrap_or_else(|_| TitleBar::new())
    }
}

// While the modal owns focus, retain the obscured editor tree between
// preview frames. GPUI re-lays it out after a resize or a child notification.
// The dialog only holds a weak link to Studio and drops this cache on close.
pub(crate) struct SettingsBackdrop(pub(crate) WeakEntity<Studio>);

impl Render for SettingsBackdrop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |studio, cx| {
                let p = Palette::new(studio.prefs.dark, cx);
                let root = div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden();
                studio.workspace(root, p, window, cx)
            })
            .unwrap_or_else(|_| div())
    }
}

impl Studio {
    pub(super) fn refresh_title(&self, cx: &mut Context<Self>) {
        if let Some(header) = &self.editor_header {
            header.update(cx, |_, cx| cx.notify());
        }
        if let Some(title) = &self.idle_title {
            title.update(cx, |title, cx| {
                title.tools.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        }
    }

    fn workspace(&self, root: Div, p: Palette, window: &mut Window, cx: &mut Context<Self>) -> Div {
        #[cfg(test)]
        crate::frame_probe::count_workspace_draw();
        let viewport = window.viewport_size();
        let panel_height: f32 = if viewport.height < px(600.) {
            126.
        } else if self.debug.active() || self.debug.build.show {
            if viewport.height >= px(820.) {
                268.
            } else {
                210.
            }
        } else {
            141.
        };
        let title = if let Some(title) = &self.idle_title {
            if self
                .current
                .is_some_and(|i| self.tabs[i].editor.focus_handle(cx).is_focused(window))
            {
                title
                    .clone()
                    .cached(
                        StyleRefinement::default()
                            .w_full()
                            .h(px(45.))
                            .flex_shrink_0(),
                    )
                    .into_any_element()
            } else {
                title.clone().into_any_element()
            }
        } else {
            self.title_bar(p, viewport.width, cx).into_any_element()
        };
        let header = if let Some(header) = &self.editor_header {
            header
                .clone()
                .cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(42. + 34.))
                        .flex_shrink_0(),
                )
                .into_any_element()
        } else {
            self.editor_header(p, cx).into_any_element()
        };
        root.child(title)
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .when(self.sidebar, |s| s.child(self.explorer(p, cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(header)
                            .child(self.content(p, cx)),
                    ),
            )
            .when(self.assist.panel, |s| {
                s.child(self.problem_panel(p, panel_height.min(190.), cx))
            })
            .when(self.debug.panel && !self.assist.panel, |s| {
                s.child(self.debug_panel(p, panel_height, cx))
            })
            .when_some(self.error.clone(), |s, error| {
                s.child(
                    row()
                        .gap(px(9.))
                        .px(px(10.))
                        .py(px(5.))
                        .bg(p.selected)
                        .child(icon(icons::TriangleAlert, 16., p.config))
                        .child(div().flex_1().child(error))
                        .child(
                            tool("dismiss", icons::X, self.tr("close"), false, p).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
            })
            .child(self.status(p, cx))
            .when(self.assist.tools_open, |s| {
                s.child(self.assistant_panel(p, cx))
            })
            .when_some(self.suggestion_panel(p, window, cx), |s, panel| {
                s.child(panel)
            })
            .when_some(self.argument_hint(p, window, cx), |s, hint| s.child(hint))
            .when(self.debug.inspector.targets.is_some(), |s| {
                s.child(self.attach_panel(p, cx))
            })
            .when(self.debug.inspector.prompt.is_some(), |s| {
                s.child(self.expression_panel(p, cx))
            })
            .when(self.language_menu, |s| s.child(self.languages_panel(p, cx)))
            .when(self.debug.points_open && self.debug.count() > 0, |s| {
                s.child(self.breakpoints_panel(p, cx))
            })
            .when_some(self.creation.as_ref(), |s, d| {
                s.child(self.creation_modal(d, p, viewport, cx))
            })
    }
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A burst can cross the saved state repeatedly between frames. Keep
        // the true dirty bit synchronous, but publish only the visible change
        // to the OS. Tab switches, saves and closes still update immediately.
        if self.current.is_some_and(|i| self.tabs[i].dirty) != self.native_title_dirty {
            self.title(window);
        }
        if self.debug.active() || self.settings.is_some() || self.language_menu {
            self.idle_title = None;
        } else {
            let project = self.project.as_ref().map(project::Project::defaults);
            let language = &self.languages.current().code;
            if self.idle_title.as_ref().is_none_or(|title| {
                let title = title.read(cx);
                title.project != project
                    || title.root != self.root
                    || title.dark != self.prefs.dark
                    || title.language != *language
            }) {
                let studio = cx.weak_entity();
                self.editor_header = None;
                let tools = cx.new(|_| ExplorerTools(studio.clone()));
                self.idle_title = Some(cx.new(|_| IdleTitle {
                    studio,
                    tools,
                    root: self.root.clone(),
                    project,
                    language: language.clone(),
                    dark: self.prefs.dark,
                }));
            }
        }
        if self.idle_title.is_none()
            || self.current.is_none()
            || self.assist.tools_open
            || self.assist.field_progress().is_some()
        {
            self.editor_header = None;
        } else if self.editor_header.is_none() {
            let studio = cx.weak_entity();
            self.editor_header = Some(cx.new(|_| EditorHeader(studio)));
        }
        let p = Palette::new(self.prefs.dark, cx);
        let root = div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.canvas)
            .text_color(p.text)
            .text_size(px(13.))
            .capture_key_down(cx.listener(Self::choice_character))
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::MoveDown, w, cx| {
                    this.navigate_choice(1, false, w, cx);
                }),
            )
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::MoveUp, w, cx| {
                    this.navigate_choice(-1, false, w, cx);
                }),
            )
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::MovePageDown, w, cx| {
                    this.navigate_choice(1, true, w, cx);
                },
            ))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::MovePageUp, w, cx| {
                    this.navigate_choice(-1, true, w, cx);
                },
            ))
            .capture_action(cx.listener(Self::enter_block))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::OutdentInline, w, cx| {
                    if this.advance_field(true, w, cx) {
                        cx.stop_propagation();
                    }
                },
            ))
            .capture_action(cx.listener(
                |this, _: &gpui_kit::component::input::IndentInline, w, cx| {
                    if (this.assist.soft_choice() && this.advance_field(false, w, cx))
                        || this.commit_suggestion(assist::Accept::Tab, w, cx)
                        || this.advance_field(false, w, cx)
                    {
                        cx.stop_propagation();
                    }
                },
            ))
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, w, cx| {
                    if this.assist.tools_open {
                        this.assist.tools_open = false;
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let menu = this.choice_editor(w, cx);
                    let visible = this.assist.help().is_some() || menu.is_some();
                    if let Some(editor) = menu {
                        editor.update(cx, |e, cx| e.dismiss_completion_overlay(cx));
                        cx.stop_propagation();
                    }
                    this.end_fields(cx);
                    this.dismiss_assistance();
                    if visible {
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &StartDebug, w, cx| {
                    this.debug_action(Action::Continue, w, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &StepInto, w, cx| this.debug_action(Action::Into, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &StepOver, w, cx| this.debug_action(Action::Over, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &StepOut, w, cx| this.debug_action(Action::Out, w, cx)),
            )
            .on_action(cx.listener(|this, _: &PauseDebug, _, cx| this.pause_debug(cx)))
            .on_action(cx.listener(|this, _: &StopDebug, w, cx| this.stop_debug(w, cx)))
            .on_action(
                cx.listener(|this, _: &EditCondition, w, cx| this.edit_condition(None, w, cx)),
            )
            .on_action(cx.listener(|this, _: &AddWatch, w, cx| {
                this.edit_expression(debug_ui::Edit::Watch(None), w, cx)
            }))
            .on_action(cx.listener(|this, _: &AttachProcess, _, cx| this.process_menu(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleBreakpoint, _, cx| this.toggle_breakpoint(None, cx)),
            )
            .on_action(cx.listener(|this, _: &SaveFile, w, cx| {
                if let Some(i) = this.current {
                    this.save(i, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseFile, w, cx| {
                if let Some(i) = this.current {
                    this.request_close(Some(i), w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseStudio, w, cx| this.request_close(None, w, cx)))
            .on_action(cx.listener(Self::next_problem))
            .on_action(cx.listener(|this, _: &Suggest, w, cx| this.offer_completions(false, w, cx)))
            .on_action(
                cx.listener(|this, _: &ListMembers, w, cx| this.offer_completions(false, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ParameterInfo, w, cx| this.signature_at_caret(true, w, cx)),
            )
            .on_action(cx.listener(|this, _: &NextFile, w, cx| this.cycle(true, w, cx)))
            .on_action(cx.listener(|this, _: &PrevFile, w, cx| this.cycle(false, w, cx)))
            .on_action(cx.listener(|this, _: &ToggleExplorer, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, w, cx| {
                this.open_settings(settings::Page::Space, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| this.toggle_theme(cx)))
            .on_action(cx.listener(|this, _: &CreateFile, w, cx| {
                this.create_dialog(project::Kind::File, w, cx)
            }))
            .on_action(cx.listener(|this, _: &CreateProject, w, cx| {
                this.create_dialog(project::Kind::Project, w, cx)
            }))
            .on_action(cx.listener(|this, _: &BuildProject, w, cx| this.build_project(w, cx)))
            .on_action(
                cx.listener(|this, _: &RunWithoutDebugging, w, cx| {
                    this.run_without_debugging(w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenFile, w, cx| this.pick(false, w, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, w, cx| this.pick(true, w, cx)));
        if let Some(d) = &self.settings {
            let background = if self.debug.active() {
                // Keep live breakpoints, watch values and builds visible.
                self.workspace(root, p, window, cx)
            } else {
                root.child(
                    d.backdrop
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                )
            };
            background.child(self.settings_modal(d, p, window.viewport_size(), cx))
        } else {
            self.workspace(root, p, window, cx)
        }
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::{Hsla, Palette, Rgba, rgb};
    #[test]
    fn controls_keep_text_and_shapes_legible() {
        fn ratio(a: Hsla, b: Hsla) -> f32 {
            let luminance = |v: Hsla| {
                let color = Rgba::from(v);
                assert!(color.a >= 0.999);
                let linear = |c: f32| {
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                0.2126 * linear(color.r)
                    + 0.7152 * linear(color.g)
                    + 0.0722 * linear(color.b)
                    + 0.05
            };
            let (x, y) = (luminance(a), luminance(b));
            x.max(y) / x.min(y)
        }
        for dark in [false, true] {
            let p = Palette::with_canvas(dark, rgb(0x808080).into());
            for (fg, bg) in [
                (p.text, p.panel),
                (p.muted, p.panel),
                (p.muted, p.hovered),
                (p.on_mode, p.mode),
                (p.on_accent, p.accent),
                (p.accent, p.panel),
                (p.accent, p.selected),
                (p.config, p.panel),
                (p.config, p.hovered),
                (p.muted, p.selected),
                (p.stop, p.panel),
            ] {
                assert!(ratio(fg, bg) >= 4.5, "text {dark} {fg:?} {bg:?}");
            }
            for (fg, bg) in [
                (p.mode_edge, p.mode),
                (p.mode_edge, p.hovered),
                (p.mode_edge, p.panel),
                (p.knob, p.mode_edge),
                (p.muted, p.panel),
                (p.slider, p.panel),
                (p.slider_thumb, p.slider),
                (p.slider_thumb, p.panel),
            ] {
                assert!(ratio(fg, bg) >= 3.0, "control {dark} {fg:?} {bg:?}");
            }
            println!(
                "dark={dark} mode {:.2} inactive {:.2} edge {:.2} switch {:.2}",
                ratio(p.on_mode, p.mode),
                ratio(p.muted, p.hovered),
                ratio(p.mode_edge, p.mode),
                ratio(p.knob, p.mode_edge)
            );
        }
    }
}
