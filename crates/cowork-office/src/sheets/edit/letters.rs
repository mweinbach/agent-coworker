//! The "format_text" operation: the look of a part of the text in a cell.

use super::cells::{Content, read_look};
use super::ops::Look;
use super::{Editor, element};
use crate::sheets::model::{Area, Value};
use crate::sheets::read_cells::unescape_text;
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

/// Parts with a look of their own that one text may have.
const MAX_RUNS: usize = 2_000;

/// A stretch of a text and its look, when it is not that of the cell.
struct Run {
    text: String,
    look: Option<Element>,
}

/// What a text part can have, since the rest of a look belongs to whole cells.
fn is_for_letters(look: &Look) -> bool {
    let letters = Look {
        bold: look.bold,
        italic: look.italic,
        underline: look.underline,
        strike: look.strike,
        font: look.font.clone(),
        size: look.size,
        color: look.color.clone(),
        script: look.script.clone(),
        ..Look::default()
    };
    letters == *look && letters != Look::default()
}

/// The stretches of a text item of the file.
fn runs_of(item: &Element) -> Vec<Run> {
    let text = |e: &Element| unescape_text(e.child("t").map(Element::text).unwrap_or_default());
    let runs: Vec<Run> = item
        .all("r")
        .map(|r| Run {
            text: text(r),
            look: r.child("rPr").cloned(),
        })
        .collect();
    if !runs.is_empty() {
        return runs;
    }
    vec![Run {
        text: text(item),
        look: None,
    }]
}

/// Cuts a stretch in two where a part begins or ends.
fn cut_at(runs: &mut Vec<Run>, at: usize) {
    let mut start = 0;
    for i in 0..runs.len() {
        let count = runs[i].text.chars().count();
        if at > start && at < start + count {
            let place = runs[i].text.char_indices().nth(at - start);
            let place = place.map_or(runs[i].text.len(), |p| p.0);
            let rest = Run {
                text: runs[i].text.split_off(place),
                look: runs[i].look.clone(),
            };
            runs.insert(i + 1, rest);
            return;
        }
        start += count;
    }
}

impl Editor<'_> {
    pub fn format_text(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        (start, length): (Option<u32>, Option<u32>),
        look: &Look,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        let (row, col) = (area.top, area.left);
        let name = self.name_of(sheet, area);
        if area.cells() != 1 {
            return Err("\"format_text\" works on the text of one cell.".into());
        }
        if !is_for_letters(look) {
            return Err(
                "Letters can have \"bold\", \"italic\", \"underline\", \"strike\", \"font\", \"size\", \"color\", and \"script\".".into(),
            );
        }
        let patch = read_look(look)?;
        let Content::Value(Value::Text(text)) = self.content_of(sheet, row, col, false)? else {
            return Err(format!(
                "{name} has no text of its own. Only parts of a typed text can have another look."
            ));
        };
        let count = text.chars().count();
        let start = start.unwrap_or(1).max(1) as usize - 1;
        let end = length.map_or(count, |l| start.saturating_add(l as usize));
        let end = end.min(count);
        if start >= end {
            return Err(format!("The text of {name} has {count} characters."));
        }
        let mut runs = self.text_runs(sheet, row, col, &text)?;
        cut_at(&mut runs, start);
        cut_at(&mut runs, end);
        if runs.len() > MAX_RUNS {
            return Err(format!("The text of {name} has too many parts."));
        }
        let style = self.style_of(sheet, row, col)?;
        let prefix = self.xml(sheet)?.prefix().to_owned();
        let mut item = element(&prefix, "is");
        let mut at = 0;
        for run in runs {
            let length = run.text.chars().count();
            let is_inside = at >= start && at + length <= end;
            at += length;
            let look = if is_inside {
                let font = self.file.styles.run_font(style, run.look, &patch);
                Some(font)
            } else {
                run.look
            };
            let mut r = element(&prefix, "r");
            if let Some(mut look) = look {
                look.walk_mut(&mut |e| e.name = format!("{prefix}{}", e.local()));
                r.push(look);
            }
            r.push(text_element(format!("{prefix}t"), &run.text));
            item.push(r);
        }
        let xml = self.xml_mut(sheet)?;
        let mut e = xml.cell_or_new(row, col);
        e.children.clear();
        e.set_attr("t", "inlineStr");
        e.push(item);
        xml.set_cell(row, col, e);
        self.touch(sheet, Area::cell(row, col));
        Ok(format!("Changed the look of a part of the text in {name}."))
    }

    fn text_runs(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        text: &str,
    ) -> Result<Vec<Run>, String> {
        let plain = vec![Run {
            text: text.to_owned(),
            look: None,
        }];
        let cell = self.xml(sheet)?.cell(row, col);
        let cell = cell.as_ref();
        if let Some(item) = cell.and_then(|e| e.child("is")) {
            return Ok(runs_of(item));
        }
        let index = cell
            .and_then(|e| e.child("v"))
            .and_then(|v| v.text().trim().parse::<usize>().ok());
        let known = index.and_then(|i| self.file.strings.get(i));
        // The list of texts is only read again when there are looks in it to keep.
        let (Some(index), Some(part)) = (
            index.filter(|_| known.is_some_and(|k| !k.runs.is_empty())),
            self.file.strings_part.clone(),
        ) else {
            return Ok(plain);
        };
        let list = self.document(&part)?;
        Ok(list.root.all("si").nth(index).map_or(plain, runs_of))
    }
}
