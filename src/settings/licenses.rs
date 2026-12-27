use super::*;

pub(crate) struct Notice {
    pub name: &'static str,
    pub license: &'static str,
    pub text: &'static str,
    pub changes: Option<&'static str>,
}

// Keep the original notices available in a standalone executable. They are
// already part of the source tree and are never read from a user's project.
pub(crate) const NOTICES: &[Notice] = &[
    Notice {
        name: "Lucide / Feather",
        license: "ISC · MIT",
        text: include_str!("../../LICENSE-LUCIDE"),
        changes: None,
    },
    Notice {
        name: "GPUI Base",
        license: "Apache-2.0",
        text: include_str!("../../vendor/gpui-base/LICENSE-APACHE"),
        changes: Some(include_str!("../../vendor/gpui-base/LITRITY-CHANGES.md")),
    },
    Notice {
        name: "zed-xim (Linux X11)",
        license: "MIT",
        text: include_str!("../../vendor/zed-xim/LICENSE"),
        changes: Some(include_str!("../../vendor/zed-xim/STUDIO.md")),
    },
];

impl Notice {
    fn full_text(&self) -> String {
        let mut text = self.text.to_owned();
        if let Some(changes) = self.changes {
            text.push_str("\n\n");
            text.push_str(changes);
        }
        text
    }
}

#[derive(Default)]
pub(crate) struct Reader {
    pub index: usize,
    pub scroll: ScrollHandle,
    pub copied: bool,
}

impl Reader {
    pub fn select(&mut self, index: usize) {
        self.index = index.min(NOTICES.len() - 1);
        self.scroll.set_offset(Default::default());
        self.copied = false;
    }

    pub fn copy(&mut self, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(NOTICES[self.index].full_text()));
        self.copied = true;
    }

    pub(super) fn handle_key(&mut self, key: &str) -> bool {
        match key {
            "left" => self.select(self.index.saturating_sub(1)),
            "right" => self.select(self.index + 1),
            "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                let current = self.scroll.offset().y;
                let bottom = -self.scroll.max_offset().y;
                let step = (self.scroll.bounds().size.height - px(24.)).max(px(24.));
                let y = match key {
                    "up" => current + px(24.),
                    "down" => current - px(24.),
                    "pageup" => current + step,
                    "pagedown" => current - step,
                    "home" => px(0.),
                    _ => bottom,
                };
                self.scroll
                    .set_offset(point(px(0.), y.clamp(bottom, px(0.))));
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::NOTICES;

    #[test]
    fn full_notices_preserve_original_text_and_change_notes() {
        for notice in NOTICES {
            let text = notice.full_text();
            assert!(!notice.text.is_empty() && text.starts_with(notice.text));
            if let Some(changes) = notice.changes {
                assert!(!changes.is_empty() && text.ends_with(changes));
            }
        }
        assert!(NOTICES[0].text.contains("Cole Bemis"));
        assert!(NOTICES[1].text.contains("END OF TERMS AND CONDITIONS"));
        assert!(NOTICES[2].text.contains("Permission is hereby granted"));
    }
}
