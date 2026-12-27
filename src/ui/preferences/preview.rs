use super::*;

// GPUI clips children to a rectangle. Paint curved edges on the only
// surfaces that reach the frame, including both layers of a theme wipe.
pub(super) const RADIUS: f32 = 9.;
const INNER: f32 = RADIUS - 1.;

// Per-frame data. The key map and compiler path stay in the dialog.
#[derive(Clone, Copy)]
pub(super) struct SampleStyle {
    dark: bool,
    font_size: u8,
    width: usize,
    tabs: bool,
    whitespace: bool,
    space_alpha: f32,
    tab_alpha: f32,
}

impl From<&Preferences> for SampleStyle {
    fn from(p: &Preferences) -> Self {
        Self {
            dark: p.dark,
            font_size: p.font_size,
            width: p.width,
            tabs: p.tabs,
            whitespace: p.whitespace,
            space_alpha: f32::from(p.space_opacity) / 100.,
            tab_alpha: f32::from(p.tab_opacity) / 100.,
        }
    }
}

pub(super) struct Sample {
    pub before: SampleStyle,
    pub now: SampleStyle,
    pub section: Page,
    pub font: SharedString,
    pub previous_font: SharedString,
    pub command: &'static str,
    pub key: String,
    pub label: String,
    pub example: String,
    pub area: Size<Pixels>,
    pub space: f32,
}

fn ease(t: f32) -> f32 {
    let v = t.clamp(0., 1.);
    v * v * (3. - 2. * v)
}

impl Sample {
    pub(super) fn render(&self, root: Div, t: f32) -> Div {
        #[cfg(test)]
        crate::frame_probe::sample_frame(t);
        // Reveal two complete surfaces. Blending foreground and background
        // simultaneously would make text disappear midway through the fade.
        let (from, to, progress) = if self.section == Page::Keys && self.command == "toggle_theme" {
            (self.now.dark, !self.now.dark, ease((t - 0.35) * 1.65))
        } else if self.section == Page::Theme {
            (!self.now.dark, self.now.dark, ease(t * 1.2))
        } else {
            (self.before.dark, self.now.dark, ease(t * 1.2))
        };
        if from == to || progress >= 1. {
            return self.surface(root, to, t);
        }
        if progress <= 0. {
            return self.surface(root, from, t);
        }
        let layer = div()
            .flex()
            .flex_col()
            .w(relative(1. / progress))
            .h_full()
            .flex_shrink_0();
        self.surface(root.relative(), from, t).child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(relative(progress))
                .overflow_hidden()
                .child(self.surface(layer, to, t)),
        )
    }

    fn surface(&self, root: Div, dark: bool, t: f32) -> Div {
        let x = ease(t * 1.25);
        let color = |night, day| sample_color(dark, night, day);
        let panel = color(0x202731, 0xf1f4f7);
        let canvas = color(0x141a21, 0xffffff);
        let text = color(0xdbe5ed, 0x314154);
        let muted = color(0x97a8bc, 0x5c6b7c);
        let accent = color(0x72d9c2, 0x007766);
        let marker = color(0xff7985, 0xc5384d);
        let (keyword, annotation) = crate::highlight::control_colors(dark);
        let string = color(0xe6bb88, 0xa95d22);
        let func = color(0x91bffc, 0x2965a8);
        let selected = color(0x213a3e, 0xe5f6f3);
        let keys = self.section == Page::Keys;
        let cmd = if keys { self.command } else { "" };
        let press = keys && (0.16..0.54).contains(&t);
        let progress = ease((t - 0.36) * 1.9);
        let done = keys && t >= 0.52;
        let compact = self.area.height < px(214.);
        let header = if compact { 26. } else { 34. };
        let footer = if keys {
            if compact { 31. } else { 42. }
        } else if compact {
            25.
        } else {
            33.
        };
        let size = if keys {
            14.
        } else {
            // Integer pixels keep the font atlas small while scrubbing sizes.
            (f32::from(self.before.font_size) * (1. - x) + f32::from(self.now.font_size) * x)
                .round()
        };
        let height = (size * 1.5).ceil().max(18.);
        let rows = ((f32::from(self.area.height) - header - footer) / height)
            .floor()
            .clamp(1., 5.) as usize;
        let changing = self.previous_font != self.font && self.section == Page::Font;
        let dim = if changing {
            0.62 + 0.76 * (x - 0.5).abs()
        } else {
            1.
        };
        let family = if changing && x < 0.5 {
            &self.previous_font
        } else {
            &self.font
        };
        let cell = (size * self.space).max(1.);
        let show = if self.before.whitespace == self.now.whitespace {
            if self.now.whitespace { 1. } else { 0. }
        } else if self.now.whitespace {
            x
        } else {
            1. - x
        };
        let initial = if self.section == Page::Space
            && self.before.width == self.now.width
            && self.before.whitespace == self.now.whitespace
        {
            0.
        } else {
            self.before.width as f32
        };
        let indent = (self.now.width as f32 * x + (1. - x) * initial) * cell;
        let explorer = if cmd == "toggle_explorer" {
            progress * 84.
        } else {
            0.
        };
        let short = f32::from(self.area.width) - explorer - 40. - indent < size * 10.8;
        let cursor = (0.52 + 0.48 * (t * 10.).cos()).max(0.3);
        let step = matches!(cmd, "over" | "into" | "out") && done;
        let active = if step || matches!(cmd, "complete" | "list_members" | "parameters") {
            3
        } else {
            2
        };
        let spot = done && matches!(cmd, "breakpoint" | "condition");
        let running = matches!(cmd, "start_debug" | "attach") && done
            || matches!(cmd, "stop" | "pause") && !done;
        let paused = matches!(cmd, "over" | "into" | "out") || cmd == "pause" && done;
        let is_other = done
            && matches!(
                cmd,
                "next_file"
                    | "prev_file"
                    | "open_file"
                    | "close_file"
                    | "open_folder"
                    | "definition"
            );
        let dot = |width: f32| {
            div()
                .w(px(width))
                .text_center()
                .flex_shrink_0()
                .text_color(muted.opacity(show * self.now.space_alpha))
                .child("·")
        };
        let gutter = |n: usize| {
            row()
                .h(px(height))
                .w_full()
                .flex_shrink_0()
                .when(n == active, |s| s.bg(selected))
                .child(
                    row()
                        .w(px(34.))
                        .flex_shrink_0()
                        .px(px(5.))
                        .justify_between()
                        .child(
                            div()
                                .size(px(9.))
                                .rounded(px(5.))
                                .when(spot && n == 2, |s| s.bg(marker)),
                        )
                        .child(
                            div()
                                .text_color(if n == active { accent } else { muted })
                                .text_size(px(11.))
                                .child(n.to_string()),
                        ),
                )
                .when((2..=4).contains(&n), |s| {
                    s.child(
                        row()
                            .w(px(indent))
                            .overflow_hidden()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .when(self.now.tabs, |s| {
                                s.child(
                                    div()
                                        .text_color(muted.opacity(show * self.now.tab_alpha))
                                        .child("→"),
                                )
                            })
                            .when(!self.now.tabs, |s| {
                                s.children((0..self.now.width).map(|_| dot(cell)))
                            }),
                    )
                })
                .when(n == active, |s| {
                    s.child(div().w(px(1.5)).h(px(size + 2.)).bg(accent.opacity(cursor)))
                })
        };
        let token =
            |value: &str, c: Hsla| div().text_color(c).flex_shrink_0().child(value.to_owned());
        let file_head = row()
            .h(px(header))
            .w_full()
            .rounded_tl(px(INNER))
            .rounded_tr(px(INNER))
            .gap(px(7.))
            .bg(panel)
            .px(px(11.))
            .flex_shrink_0()
            .child(icon(icons::CodeXml, 14., accent))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(text)
                    .child(if is_other {
                        "catalog.lits"
                    } else {
                        "main.lits"
                    }),
            )
            .when(cmd == "save_file" && !done, |s| {
                s.child(div().size(px(7.)).rounded_full().bg(accent))
            })
            .when(running, |s| s.child(icon(icons::Play, 13., accent)))
            .when(paused, |s| s.child(icon(icons::Pause, 13., string)))
            .child(div().flex_1())
            .child(div().text_color(muted).text_size(px(11.)).child("UTF-8"));

        let theme_preview = self.section == Page::Theme;
        let line1 = gutter(1)
            .when(!short && !theme_preview, |s| {
                s.child(token("entry", keyword)).child(dot(cell))
            })
            .child(token("fn", keyword))
            .child(dot(cell))
            .child(token(if theme_preview { "show" } else { "main" }, func))
            .child(token("()", text))
            .when(!short && !theme_preview, |s| {
                s.child(dot(cell))
                    .child(token("->", muted))
                    .child(dot(cell))
                    .child(token("i32", accent))
            });
        let line2 = gutter(2)
            .when(!short, |s| {
                s.child(token("local", keyword)).child(dot(cell))
            })
            .child(token(if short { "n" } else { "n:i32" }, text))
            .child(dot(cell))
            .child(token("=", muted))
            .child(dot(cell))
            .child(token("42", string))
            .child(token(";", text));
        let line3 = gutter(3)
            .when(!short, |s| {
                s.child(token("io.", text))
                    .child(token("println", func))
                    .child(token("(", text))
            })
            .child(token(&format!("\"{}\"", self.example), string))
            .when(!short, |s| s.child(token(");", text)));
        let line4 = gutter(4)
            .child(token("return", keyword))
            .child(dot(cell))
            .child(token("0", string))
            .child(token(";", text));
        let line5 = gutter(5)
            .child(token(if theme_preview { "show" } else { "main" }, func))
            .child(dot(cell))
            .child(token("end", keyword));
        let (line2, line3, line4) = if theme_preview {
            let tag = || token(":ready", annotation).font_weight(gpui_kit::FontWeight::SEMIBOLD);
            (
                gutter(2)
                    .child(token("if", keyword))
                    .child(tag())
                    .child(dot(cell))
                    .child(token("(true)", text)),
                gutter(3)
                    .child(div().w(px(indent)).flex_shrink_0())
                    .child(token("return", keyword))
                    .child(token(";", text)),
                gutter(4)
                    .child(token("if", keyword))
                    .child(tag())
                    .child(dot(cell))
                    .child(token("end", keyword)),
            )
        } else {
            (line2, line3, line4)
        };
        let snippet = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .justify_center()
            .font_family(family.clone())
            .text_size(px(size))
            .line_height(px(height))
            .whitespace_nowrap()
            .opacity(dim)
            .when(rows >= 3, |s| s.child(line1))
            .child(line2)
            .when(rows >= 2, |s| s.child(line3))
            .when(rows >= 4, |s| s.child(line4))
            .when(rows >= 5, |s| s.child(line5));
        let body = row()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(canvas)
            .overflow_hidden()
            .relative()
            .when(explorer > 0., |s| {
                s.child(
                    div()
                        .w(px(explorer))
                        .h_full()
                        .overflow_hidden()
                        .bg(panel)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.))
                                .p(px(6.))
                                .w(px(84.))
                                .text_size(px(11.))
                                .text_color(text)
                                .child(
                                    row()
                                        .gap(px(4.))
                                        .child(icon(icons::FolderOpen, 14., func))
                                        .child("src"),
                                )
                                .child(
                                    div()
                                        .rounded(px(3.))
                                        .bg(selected)
                                        .text_color(accent)
                                        .p(px(3.))
                                        .child("main.lits"),
                                )
                                .child(div().p(px(3.)).child("catalog.lits")),
                        ),
                )
            })
            .child(snippet.when(cmd == "close_studio", |s| s.opacity(1. - progress)))
            .when(
                matches!(
                    cmd,
                    "condition"
                        | "add_watch"
                        | "settings"
                        | "new_file"
                        | "new_project"
                        | "build_project"
                        | "complete"
                        | "list_members"
                        | "parameters"
                        | "quick_info"
                        | "definition"
                        | "next_problem"
                ) && progress > 0.,
                |s| {
                    let (glyph, hint) = match cmd {
                        "add_watch" => (icons::Eye, "n * 2   →   84"),
                        "condition" => (icons::CircleDot, "n == 42"),
                        "new_file" => (icons::FilePlus, "src / utils.lits"),
                        "new_project" => (icons::FolderPlus, "Demo.litsproj"),
                        "build_project" => (icons::Hammer, "Demo.litsproj   ✓"),
                        "complete" | "list_members" => (icons::CodeXml, "io.   →   println"),
                        "parameters" => (icons::Braces, "println( … )"),
                        "quick_info" => (icons::Variable, "n : i32"),
                        "definition" => (icons::FileSearch, "→  catalog.lits"),
                        "next_problem" => (icons::TriangleAlert, "→  main.lits : 3"),
                        _ => (icons::Settings, self.label.as_str()),
                    };
                    s.child(
                        row()
                            .absolute()
                            .bottom(px(5. + progress * 4.))
                            .right(px(10.))
                            .gap(px(7.))
                            .px(px(9.))
                            .h(px(26.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(accent)
                            .bg(panel)
                            .opacity(progress)
                            .child(icon(glyph, 13., accent))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(text)
                                    .child(hint.to_owned()),
                            ),
                    )
                },
            );
        let details = row()
            .flex_shrink_0()
            .rounded_bl(px(INNER))
            .rounded_br(px(INNER))
            .px(px(10.))
            .gap(px(7.))
            .h(px(footer))
            .w_full()
            .bg(panel)
            .text_size(px(12.))
            .text_color(muted)
            .when(keys, |s| {
                s.child(
                    row()
                        .h(px(if press { 20. } else { 24. }))
                        .px(px(7.))
                        .rounded(px(5.))
                        .bg(if press { accent } else { canvas })
                        .text_color(if press { canvas } else { text })
                        .child(self.key.clone()),
                )
            })
            .when(done, |s| {
                s.child(icon(
                    match cmd {
                        "save_file" => icons::Save,
                        "new_file" => icons::FilePlus,
                        "new_project" => icons::FolderPlus,
                        "build_project" => icons::Hammer,
                        "complete" | "list_members" => icons::CodeXml,
                        "parameters" => icons::Braces,
                        "quick_info" => icons::Variable,
                        "definition" => icons::FileSearch,
                        "next_problem" => icons::TriangleAlert,
                        "start_debug" => icons::Play,
                        "pause" => icons::Pause,
                        "stop" => icons::Square,
                        "breakpoint" | "condition" => icons::CircleDot,
                        "add_watch" => icons::Eye,
                        "toggle_explorer" => icons::PanelLeft,
                        "attach" => icons::Plug,
                        "over" => icons::StepForward,
                        "into" => icons::ArrowDownToLine,
                        "out" => icons::ArrowUpFromLine,
                        "settings" => icons::Settings,
                        "open_folder" => icons::FolderOpen,
                        "open_file" => icons::FileText,
                        "next_file" | "prev_file" => icons::Layers,
                        "close_file" | "close_studio" => icons::X,
                        "toggle_theme" => icons::Palette,
                        _ => icons::Check,
                    },
                    14.,
                    accent,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(if done { accent } else { muted })
                    .child(self.label.clone()),
            )
            // The reference glyphs remain available for tuning even with marks turned off.
            .when(self.section == Page::Space, |s| {
                s.child(
                    row()
                        .px(px(7.))
                        .gap(px(9.))
                        .bg(canvas)
                        .rounded(px(4.))
                        .text_size(px(15.))
                        .child(
                            div()
                                .text_color(muted.opacity(self.now.space_alpha))
                                .child("· · ·"),
                        )
                        .child(
                            div()
                                .text_color(muted.opacity(self.now.tab_alpha))
                                .child("→"),
                        ),
                )
            });
        root.child(file_head).child(body).child(details)
    }
}
