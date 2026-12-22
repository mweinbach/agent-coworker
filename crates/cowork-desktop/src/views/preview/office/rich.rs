//! Convert between native rich text and the saved character runs of one
//! paragraph. All offsets on both sides are half-open UTF-8 byte ranges.
use cowork_protocol::office::{OfficeBlock, OfficeChange, OfficeRange};
use rune::{Mark, MarkRange, TextEdit, edit::Block};

const MARKS: [Mark; 3] = [Mark::Bold, Mark::Italic, Mark::Underline];

pub(super) fn input(block: &OfficeBlock) -> TextEdit {
    let mut marks = Vec::new();
    let mut add = |start, end, flags: [bool; 3]| {
        if start < end {
            for (mark, enabled) in MARKS.into_iter().zip(flags) {
                if enabled {
                    marks.push(MarkRange::new(start..end, mark));
                }
            }
        }
    };
    let base = [block.bold, block.italic, block.underline];
    let mut pos = 0;
    for r in &block.ranges {
        if r.start < pos || block.text.get(r.start..r.end).is_none() {
            continue;
        }
        add(pos, r.start, base);
        add(
            r.start,
            r.end,
            [
                r.bold.unwrap_or(base[0]),
                r.italic.unwrap_or(base[1]),
                r.underline.unwrap_or(base[2]),
            ],
        );
        pos = r.end;
    }
    add(pos, block.text.len(), base);
    let mut e = TextEdit::from_parts(&block.text, marks, vec![Block::Paragraph])
        .allow_marks(MARKS)
        .allow_blocks([Block::Paragraph]);
    e.set_caret(0);
    e
}

pub(super) struct Field {
    pub(super) edit: TextEdit,
    saved_marks: Vec<MarkRange>,
}

impl Field {
    pub(super) fn new(block: &OfficeBlock) -> Self {
        let edit = input(block);
        Self {
            saved_marks: edit.marks().to_vec(),
            edit,
        }
    }

    pub(super) fn accept_saved(&mut self, block: &OfficeBlock) -> bool {
        if self.edit.text != block.text {
            return false;
        }
        let saved = input(block);
        if self.edit.marks() != saved.marks() {
            return false;
        }
        self.saved_marks = saved.marks().to_vec();
        self.edit.break_history_group();
        true
    }

    pub(super) fn dirty(&self, block: &OfficeBlock) -> bool {
        self.edit.text != block.text || self.saved_marks != self.edit.marks()
    }

    pub(super) fn change(&self, block: &OfficeBlock) -> OfficeChange {
        let mut change = OfficeChange {
            id: block.id.clone(),
            ..Default::default()
        };
        if self.edit.text != block.text {
            change.text = Some(self.edit.text.clone());
        }
        let marks = self.edit.marks();
        if marks == self.saved_marks || self.edit.text.is_empty() {
            return change;
        }
        // Only touch a property that actually changed. Keep unedited fonts,
        // colours, links and inherited attributes in their original runs.
        let mut edges = Vec::new();
        let mut changed = [false; 3];
        for (i, kind) in MARKS.iter().enumerate() {
            let before = self.saved_marks.iter().filter(|r| r.mark == *kind);
            let after = marks.iter().filter(|r| r.mark == *kind);
            if before.eq(after.clone()) {
                continue;
            }
            changed[i] = true;
            for r in after {
                edges.push((r.start, i, true));
                edges.push((r.end, i, false));
            }
        }
        edges.sort_unstable();
        let mut flags = [false; 3];
        let mut start = 0;
        edges.push((self.edit.text.len(), 0, false));
        for (at, i, on) in edges {
            if start < at {
                change.ranges.push(OfficeRange {
                    start,
                    end: at,
                    bold: changed[0].then_some(flags[0]),
                    italic: changed[1].then_some(flags[1]),
                    underline: changed[2].then_some(flags[2]),
                });
            }
            start = at;
            flags[i] = on;
        }
        if let [r] = change.ranges.as_slice() {
            change.bold = r.bold;
            change.italic = r.italic;
            change.underline = r.underline;
            change.ranges.clear();
        }
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_multibyte_mixed_runs_and_native_undo() {
        let b = OfficeBlock {
            text: "Café time".into(),
            bold: true,
            ranges: vec![OfficeRange {
                start: 5,
                end: 10,
                bold: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut f = Field::new(&b);
        assert!(!f.dirty(&b));
        assert_eq!(f.edit.marks(), &[MarkRange::new(0..5, Mark::Bold)]);
        f.edit.set_selection(3, 5);
        f.edit.toggle_mark(Mark::Italic);
        let patch = f.change(&b);
        assert!(patch.text.is_none());
        assert_eq!(patch.ranges.len(), 3);
        assert_eq!(patch.ranges[1].italic, Some(true));
        assert!(patch.ranges.iter().all(|r| r.bold.is_none()));
        f.edit.undo();
        assert!(!f.dirty(&b));
        f.edit.redo();
        assert!(f.dirty(&b));
    }
}
