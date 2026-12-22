//! Groups of rows and columns that can be closed.
//!
//! The file gives each row and column a level. A group is the lines next to each other with a higher
//! level than the one beside them, and that one is marked when its group is closed.

use serde::Deserialize;

use super::Editor;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::Element;

const PROPERTIES: &[&str] = &["tabColor", "outlinePr", "pageSetUpPr"];

/// The deepest level. The buttons of Excel count one more, since lines without a group are 1.
pub const MAX_LEVEL: u8 = 7;

/// What an operation wants to be different. It names rows or columns, or means the whole sheet.
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutlineChange {
    rows: Option<String>,
    columns: Option<String>,
    sheet: Option<String>,
    by: Option<i32>,
    level: Option<u8>,
    collapsed: Option<bool>,
    show_rows: Option<u8>,
    show_columns: Option<u8>,
    summary_below: Option<bool>,
    summary_right: Option<bool>,
    clear: bool,
}

/// What the file says about a row or about columns that look the same.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    first: u32,
    last: u32,
    level: u8,
    hidden: bool,
    collapsed: bool,
}

impl Line {
    fn new(first: u32, last: u32, e: &Element) -> Self {
        Self {
            first,
            last,
            level: e.index("outlineLevel").unwrap_or(0).min(MAX_LEVEL.into()) as u8,
            hidden: e.flag("hidden", false),
            collapsed: e.flag("collapsed", false),
        }
    }

    fn write(&self, e: &mut Element) {
        match self.level {
            0 => e.remove_attr("outlineLevel"),
            level => e.set_attr("outlineLevel", &level.to_string()),
        }
        for (name, is_on) in [("hidden", self.hidden), ("collapsed", self.collapsed)] {
            if is_on {
                e.set_attr(name, "1");
            } else {
                e.remove_attr(name);
            }
        }
    }
}

/// Lines in order, with the lines between them left out.
struct Lines(Vec<Line>);

impl Lines {
    fn at(&self, line: u32) -> Option<&Line> {
        let at = self.0.partition_point(|l| l.last < line);
        self.0.get(at).filter(|l| l.first <= line)
    }

    fn level(&self, line: u32) -> u8 {
        self.at(line).map_or(0, |l| l.level)
    }

    /// The highest level of the lines next to this one whose group it closes.
    fn group_of(&self, line: u32, is_after: bool) -> u8 {
        let beside = if is_after {
            line.checked_sub(1)
        } else {
            line.checked_add(1)
        };
        let level = beside.map_or(0, |l| self.level(l));
        if level > self.level(line) { level } else { 0 }
    }
}

impl Editor<'_> {
    pub fn outline(&mut self, change: &OutlineChange) -> Result<String, String> {
        if change.rows.is_some() && change.columns.is_some() {
            return Err("Give \"rows\" or \"columns\", not both.".into());
        }
        if change.level.is_some_and(|l| l > MAX_LEVEL) {
            return Err(format!("\"level\" is 0 for no group, up to {MAX_LEVEL}."));
        }
        if change.level.is_some() && change.by.is_some() {
            return Err("Give \"level\" or \"by\", not both.".into());
        }
        let lines = change.rows.as_ref().or(change.columns.as_ref());
        let is_columns = change.columns.is_some();
        let (sheet, area) = match lines {
            Some(text) => {
                let (sheet, area) = self.place(&whole(text), &change.sheet)?;
                (sheet, Some(area))
            }
            None => (self.sheet(&change.sheet)?, None),
        };
        let mut steps = Vec::new();
        if change.summary_below.is_some() || change.summary_right.is_some() {
            self.set_summaries(sheet, change);
            steps.push("Changed where totals stand.".to_owned());
        }
        if let Some(area) = area {
            let (first, last) = if is_columns {
                (area.left, area.right)
            } else {
                self.limited(Area::new((area.top, 0), (area.bottom, 0)))?;
                (area.top, area.bottom)
            };
            let by = match (change.by, change.level, change.collapsed) {
                // Naming the lines is enough to group them.
                (None, None, None) => Some(1),
                (by, ..) => by,
            };
            let level = if change.clear { Some(0) } else { change.level };
            self.group_lines(sheet, is_columns, (first, last), by, level)?;
            if let Some(collapsed) = change.collapsed {
                self.close_group(sheet, is_columns, (first, last), collapsed)?;
            }
            steps.push(format!(
                "Changed the groups of {}.",
                self.name_of(sheet, area)
            ));
        } else if change.clear {
            for is_columns in [false, true] {
                let mut lines = self.lines(sheet, is_columns, None)?;
                lines.0.retain(|l| l.level > 0 || l.collapsed);
                for line in &mut lines.0 {
                    line.hidden &= line.level == 0;
                    (line.level, line.collapsed) = (0, false);
                }
                self.write_lines(sheet, is_columns, &lines.0)?;
                self.set_depth(sheet, is_columns, Some(0));
            }
            steps.push("Took all groups apart.".to_owned());
        } else if change.by.is_some() || change.level.is_some() || change.collapsed.is_some() {
            return Err("Name the lines with \"rows\" or \"columns\".".into());
        }
        for (is_columns, shown) in [(false, change.show_rows), (true, change.show_columns)] {
            if let Some(shown) = shown {
                self.show_levels(sheet, is_columns, shown)?;
                steps.push(format!("Showed {shown} levels."));
            }
        }
        if steps.is_empty() {
            return Err("Say what to group, such as \"rows\": \"2:5\".".into());
        }
        Ok(steps.join(" "))
    }

    /// Whether the line with the total stands after its group.
    fn is_after(&self, sheet: usize, is_columns: bool) -> Result<bool, String> {
        let properties = self.xml(sheet)?.doc.root.child("sheetPr");
        let outline = properties.and_then(|p| p.child("outlinePr"));
        let name = if is_columns {
            "summaryRight"
        } else {
            "summaryBelow"
        };
        Ok(outline.is_none_or(|o| o.flag(name, true)))
    }

    fn set_summaries(&mut self, sheet: usize, change: &OutlineChange) -> Option<()> {
        let root = &mut self.xml_mut(sheet).ok()?.doc.root;
        let properties = root.ensure_ordered("sheetPr", ORDER);
        let outline = properties.ensure_ordered("outlinePr", PROPERTIES);
        let given = [
            ("summaryBelow", change.summary_below),
            ("summaryRight", change.summary_right),
        ];
        for (name, value) in given {
            match value {
                Some(true) => outline.remove_attr(name),
                Some(false) => outline.set_attr(name, "0"),
                None => {}
            }
        }
        Some(())
    }

    /// The lines that the file has settings for: all of them, or rows near some of them.
    fn lines(
        &self,
        sheet: usize,
        is_columns: bool,
        near: Option<(u32, u32)>,
    ) -> Result<Lines, String> {
        let xml = self.xml(sheet)?;
        if !is_columns {
            let numbers = match near {
                Some((first, last)) => (first.saturating_sub(1)..=last + 1).collect(),
                None => xml.row_numbers(),
            };
            let row = |r: u32| xml.row(r).map(|data| Line::new(r, r, &data.element));
            return Ok(Lines(numbers.into_iter().filter_map(row).collect()));
        }
        let entries = xml
            .doc
            .root
            .child("cols")
            .into_iter()
            .flat_map(Element::elements);
        let read = |e: &Element| {
            let (first, last) = (e.index("min")?, e.index("max")?);
            let fits = first > 0 && first <= last && last <= MAX_COLS as usize;
            fits.then(|| Line::new(first as u32 - 1, last as u32 - 1, e))
        };
        let mut lines: Vec<Line> = entries.filter_map(read).collect();
        lines.sort_by_key(|l| l.first);
        Ok(Lines(lines))
    }

    fn write_lines(
        &mut self,
        sheet: usize,
        is_columns: bool,
        lines: &[Line],
    ) -> Result<(), String> {
        for line in lines {
            if !is_columns {
                line.write(&mut self.xml_mut(sheet)?.row_mut(line.first).element);
                continue;
            }
            let default = self.default_width(sheet)?;
            for (first, _) in self.split_columns(sheet, line.first, line.last)? {
                let e = self.column_mut(sheet, first)?;
                line.write(e);
                if e.attr("width").is_none() {
                    e.set_attr("width", &default.to_string());
                }
            }
        }
        if let (false, Some(first), Some(last)) = (is_columns, lines.first(), lines.last()) {
            // Totals can leave out hidden rows.
            self.touch(
                sheet,
                Area::new((first.first, 0), (last.last, MAX_COLS - 1)),
            );
        }
        Ok(())
    }

    /// Changes the level of lines, deeper or less deep by a number or to a given one.
    fn group_lines(
        &mut self,
        sheet: usize,
        is_columns: bool,
        (first, last): (u32, u32),
        by: Option<i32>,
        level: Option<u8>,
    ) -> Result<(), String> {
        if by.is_none() && level.is_none() {
            return Ok(());
        }
        let is_after = self.is_after(sheet, is_columns)?;
        let known = self.lines(sheet, is_columns, Some((first, last)))?;
        let mut lines = known.within(first, last, !is_columns);
        let mut deepest = 0;
        for line in &mut lines {
            let old = line.level;
            line.level = match (level, by) {
                (Some(level), _) => level,
                (None, by) => {
                    let new = i32::from(old).saturating_add(by.unwrap_or(0)).max(0);
                    u8::try_from(new)
                        .ok()
                        .filter(|l| *l <= MAX_LEVEL)
                        .ok_or_else(|| format!("Groups can be at most {MAX_LEVEL} levels deep."))?
                }
            };
            deepest = deepest.max(line.level);
            // Nothing is left to open them with, so lines without a group are shown again.
            line.hidden &= old == 0 || line.level > 0;
        }
        self.write_lines(sheet, is_columns, &lines)?;
        self.set_depth(sheet, is_columns, (deepest > 0).then_some(deepest));
        let beside = if is_after {
            last + 1
        } else {
            first.wrapping_sub(1)
        };
        let mut now = self.lines(sheet, is_columns, Some((first, last)))?;
        // The line beside them may have closed a group that is not there any more.
        if now.group_of(beside, is_after) == 0
            && let Some(line) = now.0.iter_mut().find(|l| l.first == beside && l.collapsed)
        {
            line.collapsed = false;
            let line = *line;
            self.write_lines(sheet, is_columns, &[line])?;
        }
        Ok(())
    }

    /// Notes how many levels the sheet has at least, which is how much room Excel leaves for them.
    fn set_depth(&mut self, sheet: usize, is_columns: bool, depth: Option<u8>) {
        let (Some(depth), Ok(xml)) = (depth, self.xml_mut(sheet)) else {
            return;
        };
        let format = xml.doc.root.ensure_ordered("sheetFormatPr", ORDER);
        if format.attr("defaultRowHeight").is_none() {
            format.set_attr("defaultRowHeight", "15");
        }
        let name = if is_columns {
            "outlineLevelCol"
        } else {
            "outlineLevelRow"
        };
        if depth == 0 {
            format.remove_attr(name);
        } else if format.index(name).is_none_or(|old| old < depth.into()) {
            format.set_attr(name, &depth.to_string());
        }
    }

    /// Closes or opens a group. Groups inside of it that are closed stay closed.
    fn close_group(
        &mut self,
        sheet: usize,
        is_columns: bool,
        (first, last): (u32, u32),
        collapsed: bool,
    ) -> Result<(), String> {
        let is_after = self.is_after(sheet, is_columns)?;
        let known = self.lines(sheet, is_columns, Some((first, last)))?;
        let mut lines = known.within(first, last, !is_columns);
        if lines.iter().all(|l| l.level == 0) {
            return Err("These lines are not a group. Group them first.".into());
        }
        if collapsed {
            lines.iter_mut().for_each(|l| l.hidden = true);
        } else {
            let own = lines.iter().map(|l| l.level).min().unwrap_or(0);
            // The level of the closed group that the next lines belong to.
            let mut closed: Option<u8> = None;
            let mut open = |line: &mut Line| {
                if closed.is_some_and(|level| line.level < level) {
                    closed = None;
                }
                if line.collapsed && closed.is_none() {
                    line.hidden = false;
                    closed = Some(line.level + 1);
                    return;
                }
                line.hidden = closed.is_some() && line.level > own;
            };
            if is_after {
                lines.iter_mut().rev().for_each(&mut open);
            } else {
                lines.iter_mut().for_each(&mut open);
            }
        }
        let beside = if is_after {
            last.checked_add(1)
        } else {
            first.checked_sub(1)
        };
        let edge = if is_columns { MAX_COLS } else { MAX_ROWS };
        if let Some(beside) = beside.filter(|b| *b < edge) {
            let mut line = known.within(beside, beside, true)[0];
            line.collapsed = collapsed;
            lines.push(line);
        }
        lines.sort_by_key(|l| l.first);
        self.write_lines(sheet, is_columns, &lines)
    }

    /// Shows the lines up to a level, as the numbered buttons of Excel do.
    fn show_levels(&mut self, sheet: usize, is_columns: bool, shown: u8) -> Result<(), String> {
        if !(1..=MAX_LEVEL + 1).contains(&shown) {
            return Err(format!("There are 1 to {} levels to show.", MAX_LEVEL + 1));
        }
        let is_after = self.is_after(sheet, is_columns)?;
        let known = self.lines(sheet, is_columns, None)?;
        let mut changed = Vec::new();
        let mut beside = Vec::new();
        for old in &known.0 {
            let mut line = *old;
            if line.level > 0 {
                line.hidden = line.level >= shown;
                // A total can stand on a line that the file does not have yet.
                let next = if is_after {
                    line.last.checked_add(1)
                } else {
                    line.first.checked_sub(1)
                };
                beside.extend(next.filter(|n| known.at(*n).is_none()));
            }
            let group = known.group_of(if is_after { line.first } else { line.last }, is_after);
            line.collapsed = group > 0 && group >= shown;
            if line != *old {
                changed.push(line);
            }
        }
        let edge = if is_columns { MAX_COLS } else { MAX_ROWS };
        for at in beside.into_iter().filter(|b| *b < edge) {
            let group = known.group_of(at, is_after);
            if group >= shown {
                let mut line = known.within(at, at, true)[0];
                line.collapsed = true;
                changed.push(line);
            }
        }
        changed.sort_by_key(|l| l.first);
        self.write_lines(sheet, is_columns, &changed)
    }
}

impl Lines {
    /// The lines from one to another, with those that the file says nothing about. Each row is a
    /// line of its own.
    fn within(&self, first: u32, last: u32, are_single: bool) -> Vec<Line> {
        let mut found = Vec::new();
        let mut next = first;
        let plain = |first, last| Line {
            first,
            last,
            level: 0,
            hidden: false,
            collapsed: false,
        };
        let fill = |found: &mut Vec<Line>, from: u32, to: u32| {
            if are_single {
                found.extend((from..=to).map(|at| plain(at, at)));
            } else {
                found.push(plain(from, to));
            }
        };
        let start = self.0.partition_point(|l| l.last < first);
        for line in self.0[start..].iter().take_while(|l| l.first <= last) {
            let (from, to) = (line.first.max(first), line.last.min(last));
            if from > next {
                fill(&mut found, next, from - 1);
            }
            found.push(Line {
                first: from,
                last: to,
                ..*line
            });
            next = to + 1;
        }
        if next <= last {
            fill(&mut found, next, last);
        }
        found
    }
}

/// Lines written as "2:5", "3", or "B".
fn whole(text: &str) -> String {
    if text.contains(':') {
        return text.to_owned();
    }
    let line = text.rsplit('!').next().unwrap_or(text);
    format!("{text}:{line}")
}
