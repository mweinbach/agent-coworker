//! Flows body text through columns and pages.

use std::sync::Arc;

use crate::render::Rect;

use super::super::content::{
    Anchor, Block, COLUMN_BREAK, Para, PieceKind, Position, Relative, Table, Wrap,
};
use super::super::document::{Section, SectionStart, Which};
use super::table::{Carried, LaidTable, RowPart};
use super::text::{self, Context};
use super::{
    Before, Engine, Float, Flow, Halt, Item, LaidPara, MAX_PAGES, Sheet, Strip, What, line_boxes,
};

/// Room for the line above footnotes.
pub const NOTE_RULE: f32 = 8.0;
/// Text is not put beside a picture in a gap narrower than this.
const MIN_BESIDE: f32 = 72.0;

/// Where the next text goes.
struct Cursor {
    section: usize,
    column: usize,
    y: f32,
    /// Top of the columns. Below the page's top margin after a continuous section break.
    top: f32,
    bottom: f32,
    /// Columns end here when they are balanced.
    limit: Option<f32>,
    /// Lowest point used by this section's earlier columns on the page.
    deepest: f32,
    /// Nothing is in this column yet.
    fresh: bool,
    /// Text got here by running out of room, not by a break in the file.
    overflow: bool,
    before: Before,
}

impl Engine<'_> {
    pub(super) fn flow(&mut self, blocks: &[Block], endnotes: &[String]) -> Flow {
        let mut at = Cursor {
            section: 0,
            column: 0,
            y: 0.0,
            top: 0.0,
            bottom: 0.0,
            limit: None,
            deepest: 0.0,
            fresh: true,
            overflow: false,
            before: Before::default(),
        };
        self.new_page(&mut at, true)?;
        let mut from = 0;
        while from < blocks.len() {
            let end = blocks[from..]
                .iter()
                .position(|b| matches!(b, Block::Para(p) if p.section.is_some()))
                .map_or(blocks.len(), |i| from + i + 1);
            let more = end < blocks.len() && at.section + 1 < self.sections.len();
            let balanced = more && self.sections[at.section + 1].start == SectionStart::Continuous;
            if balanced && self.sections[at.section].columns.len() > 1 {
                self.balance(&mut at, &blocks[from..end]);
            }
            self.flow_blocks(&mut at, &blocks[from..end])?;
            at.limit = None;
            if more {
                self.next_section(&mut at)?;
            }
            from = end;
        }
        self.flow_endnotes(&mut at, endnotes)?;
        self.close_columns(&at);
        Ok(())
    }

    fn flow_endnotes(&mut self, at: &mut Cursor, ids: &[String]) -> Flow {
        if ids.is_empty() {
            return Ok(());
        }
        at.y += at.before.after + NOTE_RULE;
        at.before = Before::default();
        let endnotes = self.endnotes.clone();
        for id in ids {
            let Some(blocks) = endnotes.get(id) else {
                continue;
            };
            let context = Context {
                note: self.numbers.get(&(false, id.clone())).cloned(),
                ..self.body_context()
            };
            for block in blocks {
                if let Block::Para(para) = block {
                    self.flow_para(at, para, &[], &context)?;
                }
            }
        }
        Ok(())
    }

    fn body_context(&self) -> Context {
        Context {
            show_changes: self.options.show_changes,
            ..Context::default()
        }
    }

    fn flow_blocks(&mut self, at: &mut Cursor, blocks: &[Block]) -> Flow {
        let context = self.body_context();
        for (i, block) in blocks.iter().enumerate() {
            self.lay_ahead(blocks, i, self.column_width(at), &context);
            self.span = None;
            match block {
                Block::Para(para) => self.flow_para(at, para, &blocks[i + 1..], &context)?,
                Block::Table(table) => self.flow_table(at, table, &context)?,
            }
            let here = self.on as u32;
            self.spans.push(self.span.unwrap_or((here, here)));
        }
        Ok(())
    }

    fn sheet(&mut self) -> &mut Sheet {
        let on = self.on;
        &mut self.sheets[on]
    }

    /// Puts something on the page.
    fn place(&mut self, what: What, x: f32, y: f32, context: &Context) {
        let here = self.on as u32;
        self.span = Some(self.span.map_or((here, here), |(first, _)| (first, here)));
        let context = context.clone();
        self.sheet().items.push(Item {
            what,
            x,
            y,
            context,
        });
    }

    fn margin_height(&mut self, section: usize, which: Which, header: bool) -> f32 {
        if let Some(height) = self.margins.get(&(section, which, header)) {
            return *height;
        }
        let height = self.margin_text(section, which, header, None).height;
        self.margins.insert((section, which, header), height);
        height
    }

    // --- Pages, columns, and sections -------------------------------------------------------

    fn section(&self, at: &Cursor) -> &Section {
        &self.sections[at.section]
    }

    fn column_x(&self, at: &Cursor) -> f32 {
        let s = self.section(at);
        s.margins[1]
            + s.columns[..at.column]
                .iter()
                .map(|c| c.0 + c.1)
                .sum::<f32>()
    }

    fn column_width(&self, at: &Cursor) -> f32 {
        self.section(at).columns[at.column].0
    }

    /// The lowest point text can reach on this page.
    fn limit(&self, at: &Cursor) -> f32 {
        let bottom = at.bottom - self.sheets[self.on].notes_height;
        at.limit.map_or(bottom, |l| l.min(bottom))
    }

    fn new_page(&mut self, at: &mut Cursor, first_of_section: bool) -> Flow {
        self.close_columns(at);
        if self.sheets.len() >= MAX_PAGES {
            self.note(format!(
                "The document is longer than {MAX_PAGES} pages. The rest is not drawn."
            ));
            return Err(Halt::Full);
        }
        if self.limits.is_over(self.sheets.len()) {
            return Err(Halt::Limit);
        }
        let previous = self.sheets.last().map_or(0, |s| s.number);
        let section = &self.sections[at.section];
        let number = section
            .first_number
            .filter(|_| first_of_section)
            .unwrap_or(previous + 1);
        let which = self.which(at.section, number, first_of_section);
        let header = self.margin_height(at.section, which, true);
        let footer = self.margin_height(at.section, which, false);
        let section = &self.sections[at.section];
        let mut top = section.margins[0].max(section.header_distance + header);
        let mut bottom = section.height - section.margins[2].max(section.footer_distance + footer);
        if bottom - top < 36.0 {
            // A header or footer that fills the page would leave no room for text.
            top = section.margins[0];
            bottom = section.height - section.margins[2];
        }
        self.sheets.push(Sheet {
            section: at.section,
            number,
            which: Some(which),
            ..Sheet::default()
        });
        self.on = self.sheets.len() - 1;
        at.top = top;
        at.bottom = bottom;
        at.y = top;
        at.column = 0;
        at.deepest = top;
        at.fresh = true;
        at.overflow = !first_of_section;
        at.before = Before::default();
        Ok(())
    }

    /// Draws the lines between the columns used so far.
    fn close_columns(&mut self, at: &Cursor) {
        if self.sheets.is_empty() {
            return;
        }
        let deepest = at.deepest.max(at.y);
        let sheet = self.sheets.len() - 1;
        self.sheets[sheet].used = self.sheets[sheet].used.max(deepest);
        let section = &self.sections[at.section];
        if section.column_line && section.columns.len() > 1 && deepest > at.top {
            let mut x = section.margins[1];
            let mut rules = Vec::new();
            for column in &section.columns[..section.columns.len() - 1] {
                x += column.0 + column.1;
                rules.push((x - column.1 / 2.0, at.top, deepest));
            }
            self.sheets[sheet].rules.extend(rules);
        }
    }

    /// Moves to the next column, or the next page after the last one.
    fn advance(&mut self, at: &mut Cursor) -> Flow {
        at.deepest = at.deepest.max(at.y);
        if at.column + 1 < self.section(at).columns.len() {
            at.column += 1;
            at.y = at.top;
            at.fresh = true;
            at.overflow = true;
            at.before = Before::default();
            if at.column + 1 == self.section(at).columns.len() {
                // What does not fit the balanced height goes in the last column.
                at.limit = None;
            }
            return Ok(());
        }
        self.new_page(at, false)
    }

    /// A page break in the file.
    fn hard_page(&mut self, at: &mut Cursor) -> Flow {
        at.limit = None;
        self.new_page(at, false)?;
        at.overflow = false;
        Ok(())
    }

    fn next_section(&mut self, at: &mut Cursor) -> Flow {
        let next = &self.sections[at.section + 1];
        let same_page = {
            let now = self.section(at);
            next.width == now.width && next.height == now.height
        };
        let start = next.start;
        if start == SectionStart::Continuous && same_page {
            self.close_columns(at);
            at.section += 1;
            at.y = at.deepest.max(at.y) + std::mem::take(&mut at.before).after;
            at.top = at.y;
            at.deepest = at.y;
            at.column = 0;
            at.fresh = false;
            at.bottom = self.bottom_for(at);
            return Ok(());
        }
        if start == SectionStart::Column && same_page {
            at.section += 1;
            return self.advance(at);
        }
        self.close_columns(at);
        at.section += 1;
        // Sections that start on an odd or even page can leave a blank page before them.
        let next_number = self.sections[at.section]
            .first_number
            .unwrap_or(self.sheets.last().map_or(0, |s| s.number) + 1);
        let wrong_side = match start {
            SectionStart::OddPage => next_number % 2 == 0,
            SectionStart::EvenPage => next_number % 2 != 0,
            _ => false,
        };
        if wrong_side {
            let number = self.sheets.last().map_or(0, |s| s.number) + 1;
            self.sheets.push(Sheet {
                section: at.section,
                number,
                ..Sheet::default()
            });
        }
        self.new_page(at, true)
    }

    /// The bottom margin of a section that starts part way down a page.
    fn bottom_for(&self, at: &Cursor) -> f32 {
        let s = self.section(at);
        at.bottom.min(s.height - s.margins[2]).max(at.y)
    }

    /// Ends the columns early enough that the last page's columns come out even.
    fn balance(&mut self, at: &mut Cursor, blocks: &[Block]) {
        let width = self.column_width(at);
        let context = self.body_context();
        let strips = self.lay_blocks(blocks, width, &context);
        let columns = self.section(at).columns.len();
        let room = self.limit(at) - at.y;
        let fits = |height: f32| {
            let mut used = 1;
            let mut y = 0.0;
            for strip in &strips.list {
                if strip.height > height {
                    return false;
                }
                if y > 0.0 && y + strip.gap + strip.height > height {
                    used += 1;
                    y = 0.0;
                }
                y += strip.gap + strip.height;
            }
            used <= columns
        };
        if !fits(room) {
            return;
        }
        let (mut low, mut high) = (0.0, room);
        for _ in 0..16 {
            let middle = (low + high) / 2.0;
            if fits(middle) {
                high = middle;
            } else {
                low = middle;
            }
        }
        at.limit = Some(at.y + high + 1.0);
    }

    // --- Footnotes --------------------------------------------------------------------------

    fn lay_note(&mut self, id: &str) -> Arc<super::Strips> {
        if let Some(done) = self.laid_notes.get(id) {
            return done.clone();
        }
        let footnotes = self.footnotes.clone();
        let blocks = footnotes.get(id).map_or(&[][..], Vec::as_slice);
        let section = &self.sections[self.sheets[self.on].section];
        let width = section.width - section.margins[1] - section.margins[3];
        let context = Context {
            note: self.numbers.get(&(true, id.to_owned())).cloned(),
            show_changes: self.options.show_changes,
            ..Context::default()
        };
        let strips = Arc::new(self.lay_blocks(blocks, width, &context));
        self.laid_notes.insert(id.to_owned(), strips.clone());
        strips
    }

    fn notes_room(&mut self, ids: &[String]) -> f32 {
        let notes: f32 = ids.iter().map(|id| self.lay_note(id).height).sum();
        let first = self.sheets[self.on].notes.is_empty() && !ids.is_empty();
        notes + if first { NOTE_RULE } else { 0.0 }
    }

    fn place_notes(&mut self, at: &Cursor, ids: &[String]) {
        for id in ids {
            let note = self.lay_note(id);
            let first = self.sheets[self.on].notes.is_empty();
            let mut room = at.bottom - self.sheets[self.on].notes_height - at.y;
            let mut height = if first { NOTE_RULE } else { 0.0 };
            let mut kept: Vec<Strip> = Vec::new();
            for strip in &note.list {
                let need = strip.gap + strip.height;
                if need > room && !kept.is_empty() {
                    self.messages
                        .insert("Part of a very long footnote is not drawn.".into());
                    break;
                }
                room -= need;
                height += need;
                kept.push(strip.clone());
            }
            let sheet = self.sheet();
            sheet.notes.extend(kept);
            sheet.notes_height += height;
        }
    }

    // --- Paragraphs -------------------------------------------------------------------------

    fn flow_para(
        &mut self,
        at: &mut Cursor,
        para: &Arc<Para>,
        after: &[Block],
        context: &Context,
    ) -> Flow {
        let props = &para.props;
        if props.page_break_before == Some(true) && !(at.fresh && at.column == 0) {
            self.hard_page(at)?;
        }
        let mut width = self.column_width(at);
        let mut laid = self.kept_para(para, width, context);
        let mut gap = self.space_between(&at.before, &laid);
        if let Some(Block::Para(next)) = after.first()
            && props.bottom.is_some()
            && super::same_borders(para, next)
        {
            Arc::make_mut(&mut laid).bottom = 0.0;
        }
        if at.fresh && at.overflow {
            gap = 0.0;
        }
        if Self::joins(&at.before, para) {
            Self::join_borders(&at.before, Arc::make_mut(&mut laid), &mut gap);
        }
        if !at.fresh {
            let need = gap + self.kept_height(&laid, after, width, context);
            let left = self.limit(at) - at.y;
            let whole_column = at.bottom - at.top;
            if need > left + 0.01 && need <= whole_column {
                self.advance(at)?;
                return self.flow_para(at, para, after, context);
            }
        }

        let anchored = para
            .pieces
            .iter()
            .any(|p| matches!(&p.kind, PieceKind::Object(o) if o.anchor.is_some()));
        let mut objects_placed = !anchored;
        let mut start = 0;
        loop {
            if !objects_placed && (at.fresh || self.first_line_fits(at, &laid, gap)) {
                objects_placed = true;
                let y = at.y + gap;
                self.place_anchored(para, at, y, context);
            }
            if start == 0 || at.fresh {
                let top = at.y + gap + if start == 0 { laid.top } else { 0.0 };
                let offset = laid
                    .lines
                    .get(start)
                    .map_or(0, |l| l.offset + l.layout.lines[l.index].range.start);
                let beside = self.floats_near(at, top, laid.height());
                let was_beside = laid.lines[start..]
                    .iter()
                    .any(|l| l.dx != 0.0 || l.gap != 0.0)
                    || laid.width != self.column_width(at);
                if beside || (was_beside && start > 0) {
                    width = self.column_width(at);
                    let laid = Arc::make_mut(&mut laid);
                    self.lay_beside(at, laid, start, offset, top, width, context);
                }
            }
            let count = self.fitting_lines(at, &laid, start, gap);
            if count == 0 {
                self.advance(at)?;
                if at.overflow {
                    gap = 0.0;
                }
                continue;
            }
            at.y += gap;
            gap = 0.0;
            let end = start + count;
            let notes: Vec<String> = laid.lines[start..end]
                .iter()
                .flat_map(|l| l.notes.iter().cloned())
                .collect();
            let x = self.column_x(at);
            self.place(What::Para(laid.clone(), start..end), x, at.y, context);
            at.y += laid.height_of(start..end);
            at.fresh = false;
            self.place_notes(at, &notes);
            let broke = laid.lines[end - 1].break_after;
            start = end;
            match broke {
                Some(COLUMN_BREAK) => {
                    self.advance(at)?;
                    at.overflow = false;
                }
                Some(_) => self.hard_page(at)?,
                None if start < laid.lines.len() => self.advance(at)?,
                None => {}
            }
            if start >= laid.lines.len() {
                if broke.is_none() {
                    at.before = Before {
                        after: laid.after,
                        para: Some(para.clone()),
                    };
                }
                return Ok(());
            }
        }
    }

    fn first_line_fits(&mut self, at: &Cursor, laid: &LaidPara, gap: f32) -> bool {
        let line = laid.lines.first().map_or(0.0, |l| l.height);
        at.y + gap + laid.top + line <= self.limit(at) + 0.01
    }

    /// How many lines from `start` go on this page, following the rules on widows and orphans.
    fn fitting_lines(&mut self, at: &Cursor, laid: &LaidPara, start: usize, gap: f32) -> usize {
        let limit = self.limit(at);
        let mut y = at.y + gap + if start == 0 { laid.top } else { 0.0 };
        let mut notes: Vec<String> = Vec::new();
        let total = laid.lines.len() - start;
        let mut count = 0;
        let mut broke = false;
        for line in &laid.lines[start..] {
            let mut notes_here = notes.clone();
            notes_here.extend(line.notes.iter().cloned());
            let mut need = y + line.gap + line.height - line.lead;
            if count + 1 == total {
                need += laid.bottom;
            }
            if need + self.notes_room(&notes_here) > limit + 0.05 {
                break;
            }
            y += line.gap + line.height;
            notes = notes_here;
            count += 1;
            if line.break_after.is_some() {
                broke = true;
                break;
            }
        }
        if count == total || broke {
            return count;
        }
        let first = start == 0;
        if !at.fresh && laid.para.props.keep_lines == Some(true) {
            let room = at.bottom - at.top;
            if laid.height() <= room {
                return 0;
            }
        }
        if laid.para.props.widow_control != Some(false) {
            if total - count == 1 && count > 0 {
                count -= 1;
            }
            if count == 1 && first {
                count = 0;
            }
        }
        if count == 0 && at.fresh {
            // A line taller than the page still has to go somewhere.
            return 1;
        }
        count
    }

    /// The height that must stay together from the top of this paragraph: with "keep with next",
    /// the paragraphs that follow up to the first lines of one without it.
    fn kept_height(
        &mut self,
        laid: &LaidPara,
        after: &[Block],
        width: f32,
        context: &Context,
    ) -> f32 {
        if laid.para.props.keep_next != Some(true)
            || laid.lines.iter().any(|l| l.break_after.is_some())
        {
            return 0.0;
        }
        let mut height = laid.height();
        let mut before = Before {
            after: laid.after,
            para: Some(laid.para.clone()),
        };
        for block in after.iter().take(40) {
            match block {
                Block::Para(next) => {
                    if next.props.page_break_before == Some(true) {
                        break;
                    }
                    let next = self.kept_para(next, width, context);
                    height += self.space_between(&before, &next);
                    if next.para.props.keep_next == Some(true) {
                        height += next.height();
                        before = Before {
                            after: next.after,
                            para: Some(next.para.clone()),
                        };
                        continue;
                    }
                    let lines = match next.lines.len() {
                        _ if next.para.props.keep_lines == Some(true) => next.lines.len(),
                        n if n <= 3 => n,
                        _ => 2,
                    };
                    height += next.top + next.lines[..lines].iter().map(|l| l.height).sum::<f32>();
                }
                Block::Table(table) => {
                    let table = self.kept_table(table, width, context);
                    let rows = table.header_rows().max(1).min(table.rows.len());
                    let rows = (rows + usize::from(table.header_rows() > 0)).min(table.rows.len());
                    height += before.after;
                    height += table.rows[..rows].iter().map(|r| r.height).sum::<f32>();
                }
            }
            break;
        }
        height
    }

    // --- Pictures and boxes placed on the page ----------------------------------------------

    fn anchor_rect(&self, at: &Cursor, anchor: &Anchor, size: (f32, f32), y: f32) -> Rect {
        let s = self.section(at);
        let (column, width) = (self.column_x(at), self.column_width(at));
        let [top, left, bottom, right] = s.margins;
        let across = match anchor.horizontal.0 {
            Relative::Page => (0.0, s.width),
            Relative::Margin => (left, s.width - right),
            Relative::LeftMargin => (0.0, left),
            Relative::RightMargin => (s.width - right, s.width),
            _ => (column, column + width),
        };
        let down = match anchor.vertical.0 {
            Relative::Page => (0.0, s.height),
            Relative::Margin | Relative::Column => (top, s.height - bottom),
            Relative::TopMargin => (0.0, top),
            Relative::BottomMargin => (s.height - bottom, s.height),
            _ => (y, y),
        };
        let place = |(from, to): (f32, f32), size: f32, position: Position| match position {
            Position::Offset(offset) => from + offset,
            Position::Start => from,
            Position::Center => (from + to - size) / 2.0,
            Position::End => to - size,
        };
        let x = place(across, size.0, anchor.horizontal.1);
        let mut y = place(down, size.1, anchor.vertical.1);
        if anchor.vertical.0 == Relative::Paragraph && anchor.wrap != Wrap::None {
            // Word keeps such a picture on the page of its paragraph.
            y = y.min(at.bottom - size.1).max(0.0);
        }
        Rect::new(x, y, size.0, size.1)
    }

    fn place_anchored(&mut self, para: &Arc<Para>, at: &Cursor, y: f32, context: &Context) {
        for (index, piece) in para.pieces.iter().enumerate() {
            let PieceKind::Object(object) = &piece.kind else {
                continue;
            };
            let Some(anchor) = &object.anchor else {
                continue;
            };
            let rect = self.anchor_rect(at, anchor, (object.width, object.height), y);
            if anchor.wrap != Wrap::None {
                self.add_float(anchor, rect);
            }
            let size = (rect.w, rect.h);
            let what = What::Object(para.clone(), index, size, anchor.behind);
            self.place(what, rect.x, rect.y, context);
        }
    }

    fn add_float(&mut self, anchor: &Anchor, rect: Rect) {
        let [top, left, bottom, right] = anchor.distance;
        let full = anchor.wrap == Wrap::TopAndBottom;
        self.sheet().floats.push(Float {
            rect: Rect::new(
                rect.x - left,
                rect.y - top,
                rect.w + left + right,
                rect.h + top + bottom,
            ),
            full,
        });
    }

    fn floats_near(&self, at: &Cursor, y: f32, height: f32) -> bool {
        let x = self.column_x(at);
        let width = self.column_width(at);
        self.sheets[self.on].floats.iter().any(|f| {
            f.rect.y < y + height
                && f.rect.y + f.rect.h > y
                && f.rect.x < x + width
                && f.rect.x + f.rect.w > x
        })
    }

    /// The widest free stretch beside pictures for a line at `y`, relative to the column. When there
    /// is none, the second value says where to try again.
    fn free_stretch(
        &self,
        at: &Cursor,
        y: f32,
        height: f32,
        width: f32,
    ) -> Result<(f32, f32), f32> {
        let x = self.column_x(at);
        let mut free = vec![(0.0f32, width)];
        let mut next = f32::MAX;
        let mut blocked = false;
        for f in &self.sheets[self.on].floats {
            if f.rect.y >= y + height || f.rect.y + f.rect.h <= y + 0.01 {
                continue;
            }
            let (left, right) = if f.full {
                (0.0, width)
            } else {
                (f.rect.x - x, f.rect.x + f.rect.w - x)
            };
            if right <= 0.0 || left >= width {
                continue;
            }
            blocked = true;
            next = next.min(f.rect.y + f.rect.h);
            free = free
                .into_iter()
                .flat_map(|(a, b)| [(a, b.min(left)), (a.max(right), b)])
                .filter(|(a, b)| b > a)
                .collect();
        }
        let best = free
            .into_iter()
            .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)));
        match best {
            Some(best) if !blocked || best.1 - best.0 >= MIN_BESIDE.min(width) => Ok(best),
            _ => Err(next),
        }
    }

    /// Lays out the rest of a paragraph line by line around pictures.
    #[expect(clippy::too_many_arguments, reason = "one call site")]
    fn lay_beside(
        &mut self,
        at: &Cursor,
        laid: &mut LaidPara,
        start: usize,
        offset: usize,
        y: f32,
        width: f32,
        context: &Context,
    ) {
        let para = laid.para.clone();
        let mut fresh = self.lay_para(&para, width, context);
        let mut shown = text::show(&para, context, &self.numbers);
        let options = text::options(&para, width, self.docx.formats.settings.default_tab);
        let background = para.props.fill.flatten().or(context.background);
        if let Some(label) = &para.label {
            text::add_label(
                self.book, self.cache, label, &options, background, &mut shown,
            );
        }
        let length: usize = shown.runs.iter().map(|r| r.text.len()).sum();
        let mut lines = Vec::new();
        let mut offset = offset;
        let mut y = y;
        let mut gap = 0.0;
        let usual = fresh.lines.first().map_or(12.0, |l| l.height);
        while lines.len() < 5000 {
            let (from, to) = match self.free_stretch(at, y, usual, width) {
                Ok(stretch) => stretch,
                Err(next) if next > y && next < f32::MAX => {
                    gap += next - y;
                    y = next;
                    continue;
                }
                Err(_) => (0.0, width),
            };
            let mut options = options.clone();
            options.width = to - from;
            // The indents count from the column's edges, not from the picture.
            options.indent = (options.indent - from).max(0.0);
            options.indent_right = (options.indent_right - (width - to)).max(0.0);
            if offset > 0 {
                options.first_line_indent = 0.0;
            }
            let runs = text::runs_from(&shown.runs, offset);
            let layout = self.cache.paragraph(self.book, &runs, &options);
            let mut boxes = line_boxes(&layout, offset, from, options.line_height);
            // Below the pictures the rest can stay as it was laid out.
            let clear = !self.floats_near(at, y, f32::MAX / 4.0);
            if !clear {
                boxes.truncate(1);
            }
            let Some(last) = boxes.last() else {
                break;
            };
            offset += last.layout.lines[last.index].range.end;
            // Skip the line break that ended the line.
            let ended = {
                let text: String = shown.runs.iter().map(|r| r.text.as_str()).collect();
                text.as_bytes().get(offset) == Some(&b'\n')
            };
            if ended && !clear {
                offset += 1;
            }
            boxes[0].gap = std::mem::take(&mut gap);
            y += boxes.iter().map(|b| b.height).sum::<f32>();
            lines.extend(boxes);
            if clear || offset >= length {
                break;
            }
        }
        for (break_at, kind) in &shown.breaks {
            let line = lines
                .iter_mut()
                .find(|l| l.offset + l.layout.lines[l.index].range.end + 1 == *break_at);
            if let Some(line) = line {
                line.break_after = Some(*kind);
            }
        }
        for (note_at, id) in shown.notes {
            let line = lines
                .iter_mut()
                .rev()
                .find(|l| l.offset + l.layout.lines[l.index].range.start <= note_at);
            if let Some(line) = line {
                line.notes.push(id);
            }
        }
        std::mem::swap(&mut fresh.map, &mut laid.map);
        laid.width = width;
        laid.lines.truncate(start);
        laid.lines.extend(lines);
    }

    // --- Tables -----------------------------------------------------------------------------

    fn flow_table(&mut self, at: &mut Cursor, table: &Arc<Table>, context: &Context) -> Flow {
        let width = self.column_width(at);
        let laid = self.kept_table(table, width, context);
        if laid.rows.is_empty() {
            return Ok(());
        }
        if let Some(anchor) = &table.float
            && laid.width < width * 0.9
            && laid.height() < (at.bottom - at.top) * 0.9
        {
            let size = (laid.width, laid.height());
            let mut y = at.y + at.before.after;
            if anchor.vertical.0 == Relative::Paragraph && y + size.1 > self.limit(at) {
                self.advance(at)?;
                y = at.y;
            }
            let rect = self.anchor_rect(at, anchor, size, y);
            let parts = laid.whole_rows(0..laid.rows.len());
            let what = What::Rows(laid, parts, Carried::new());
            self.place(what, rect.x, rect.y, context);
            self.add_float(anchor, rect);
            return Ok(());
        }
        if !(at.fresh && at.overflow) {
            at.y += at.before.after;
        }
        at.before = Before::default();
        let headers = laid.header_rows();
        let header_height: f32 = laid.rows[..headers].iter().map(|r| r.height).sum();
        let repeat = headers > 0 && header_height < (at.bottom - at.top) * 0.5;
        // Rows left to paint, and where to go on in the cells of a row that was split.
        let mut row = 0;
        let mut starts: Vec<usize> = Vec::new();
        let mut carried = Carried::new();
        let mut continued = false;
        while row < laid.rows.len() {
            if continued && repeat && row >= headers {
                let parts = laid.whole_rows(0..headers);
                let x = self.column_x(at) + laid.x;
                let what = What::Rows(laid.clone(), parts, Carried::new());
                self.place(what, x, at.y, context);
                at.y += header_height;
            }
            let fit = self.fitting_rows(at, &laid, row, &starts);
            let mut parts: Vec<RowPart> = Vec::new();
            let mut notes = Vec::new();
            for index in row..row + fit {
                let first = if index == row {
                    std::mem::take(&mut starts)
                } else {
                    Vec::new()
                };
                let height = laid.rest_height(index, &first);
                parts.push(RowPart {
                    row: index,
                    height,
                    starts: first,
                    ends: Vec::new(),
                });
                notes.extend(laid.rows[index].notes.iter().cloned());
            }
            row += fit;
            let used: f32 = parts.iter().map(|p| p.height).sum();
            if row < laid.rows.len() {
                let room = self.limit(at) - at.y - used - self.notes_room(&notes);
                let whole_page = at.bottom - at.top - if repeat { header_height } else { 0.0 };
                let too_tall = laid.rest_height(row, &starts) > whole_page;
                let nothing = parts.is_empty() && (at.fresh || continued);
                if (laid.can_split(row) || too_tall || nothing)
                    && let Some(part) = laid.split(row, &starts, room, nothing && too_tall)
                {
                    starts.clone_from(&part.ends);
                    parts.push(part);
                }
            }
            if parts.is_empty() && at.fresh {
                // Always make progress, even with a row that cannot be split.
                let height = laid.rest_height(row, &starts);
                parts.push(RowPart {
                    row,
                    height,
                    starts: std::mem::take(&mut starts),
                    ends: Vec::new(),
                });
                notes.extend(laid.rows[row].notes.iter().cloned());
                row += 1;
            }
            if !parts.is_empty() {
                let x = self.column_x(at) + laid.x;
                let height = parts.iter().map(|p| p.height).sum::<f32>();
                let before = carried.clone();
                laid.pass(&parts, &mut carried);
                self.place(What::Rows(laid.clone(), parts, before), x, at.y, context);
                at.y += height;
                at.fresh = false;
                self.place_notes(at, &notes);
            }
            if row < laid.rows.len() {
                self.advance(at)?;
                continued = true;
            }
        }
        at.before = Before::default();
        Ok(())
    }

    /// How many whole rows from `row` fit on this page.
    fn fitting_rows(
        &mut self,
        at: &Cursor,
        laid: &LaidTable,
        row: usize,
        starts: &[usize],
    ) -> usize {
        let limit = self.limit(at);
        let mut y = at.y;
        let mut notes: Vec<String> = Vec::new();
        let mut fit = 0;
        for index in row..laid.rows.len() {
            let starts = if index == row { starts } else { &[] };
            let height = laid.rest_height(index, starts);
            let mut here = notes.clone();
            here.extend(laid.rows[index].notes.iter().cloned());
            if y + height + self.notes_room(&here) > limit + 0.05 {
                break;
            }
            y += height;
            notes = here;
            fit += 1;
        }
        if row + fit >= laid.rows.len() || at.fresh {
            return fit;
        }
        // Do not leave header rows, or rows kept with the next one, at the bottom of a page.
        let mut keep = fit;
        while keep > 0 && (laid.rows[row + keep - 1].keep_next || row + keep == laid.header_rows())
        {
            keep -= 1;
        }
        if keep == 0 && row > 0 { fit } else { keep }
    }
}
