//! A batch of edits preserves a prefix and a suffix of the preceding buffer.
//! Keep their intersection across a burst and compare only the middle when
//! undo or a replacement makes the byte length equal to the saved length.
use gpui_kit::component::input::{InputEdit, Rope};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edges {
    pub prefix: usize,
    pub suffix: usize,
}

impl Edges {
    pub fn batch(edits: &[(InputEdit, Rope)]) -> Self {
        let mut result = Self {
            prefix: usize::MAX,
            suffix: usize::MAX,
        };
        if edits.is_empty() {
            return Self {
                prefix: 0,
                suffix: 0,
            };
        }
        for (edit, after) in edits {
            result.combine(Self {
                prefix: edit.start_byte,
                suffix: after.len().saturating_sub(edit.new_end_byte),
            });
        }
        result
    }
    pub fn combine(&mut self, edit: Self) {
        self.prefix = self.prefix.min(edit.prefix);
        self.suffix = self.suffix.min(edit.suffix);
    }

    pub fn matches(&self, saved: &Rope, text: &Rope) -> bool {
        if saved.len() != text.len() {
            return false;
        }
        let end = text.len().saturating_sub(self.suffix);
        if self.prefix > end
            || !saved.is_char_boundary(self.prefix)
            || !saved.is_char_boundary(end)
            || !text.is_char_boundary(self.prefix)
            || !text.is_char_boundary(end)
        {
            return saved == text;
        }
        saved.slice(self.prefix..end) == text.slice(self.prefix..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::RopeExt;
    #[test]
    fn comparison_agrees_with_full_text_after_disjoint_replacements_and_undo() {
        let saved = Rope::from("한글💫 abcd\n🦀");
        let mut text = saved.clone();
        let mut touched = None::<Edges>;
        for (r, insert) in [
            (11..12, "A"),
            (13..15, "xx"),
            (11..12, "a"),
            (13..15, "cd"),
            (0..6, "🔥"),
            (0..4, "한글"),
            (0..0, "α"),
            (2..2, "β"),
            (0..4, ""),
        ] {
            let old = text.clone();
            text.replace(r.clone(), insert);
            let edit = InputEdit {
                start_byte: r.start,
                old_end_byte: r.end,
                new_end_byte: r.start + insert.len(),
                start_position: old.offset_to_point(r.start),
                old_end_position: old.offset_to_point(r.end),
                new_end_position: text.offset_to_point(r.start + insert.len()),
            };
            let delta = Edges::batch(&[(edit, text.clone())]);
            let edges = touched.get_or_insert(delta);
            edges.combine(delta);
            let same = edges.matches(&saved, &text);
            assert_eq!(same, saved == text);
            if same {
                touched = None;
            }
        }
        assert!(touched.is_none());
    }
}
