//! Draws one sheet of an open workbook a piece at a time, for an editor that scrolls through it.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::grid::{Metrics, Options, Painter, Pictures, drawing_rect};
use crate::render::{Color, Op, Page, RasterOptions, RasterPage, Rect, Transform, rasterize};
use crate::sheets::looks::{Looks, SheetFacts};
use crate::sheets::model::{Area, DrawingKind, FileKind, MAX_COLS, MAX_ROWS, Workbook};
use crate::sheets::package::Package;

/// Columns after a piece whose text may reach back into it.
const REACH: u32 = 4;

pub struct SheetCanvas {
    book: Arc<Workbook>,
    bytes: Arc<[u8]>,
    index: usize,
    metrics: Arc<Metrics>,
    facts: Arc<SheetFacts>,
    pictures: Pictures,
    notes: BTreeSet<String>,
}

impl SheetCanvas {
    /// `bytes` is the file that the workbook was read from.
    pub fn new(book: Arc<Workbook>, bytes: Arc<[u8]>, index: usize) -> Self {
        let looks = Looks::new(&book, index);
        let notes = looks.notes().clone();
        let facts = looks.into_facts();
        let metrics = Arc::new(Metrics::new(&book, &book.sheets[index]));
        Self {
            book,
            bytes,
            index,
            metrics,
            facts,
            pictures: Pictures::default(),
            notes,
        }
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// Where the rows and columns are.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// The cells as they look, with the rules of the sheet already worked out.
    pub fn looks(&self) -> Looks<'_> {
        Looks::with_facts(&self.book, self.index, self.facts.clone())
    }

    /// What the pieces drawn so far leave out, in plain words.
    pub fn notes(&self) -> &BTreeSet<String> {
        &self.notes
    }

    /// Draws the piece of the sheet that starts at `x` and `y`, in points, with `scale` pixels for
    /// each point.
    pub fn draw(
        &mut self,
        (x, y): (f64, f64),
        (width, height): (f64, f64),
        scale: f64,
    ) -> Result<RasterPage, String> {
        let metrics = self.metrics.clone();
        let last_row = metrics.row_at(y + height).min(MAX_ROWS - 1);
        let last_col = metrics.col_at(x + width).saturating_add(REACH);
        let area = Area {
            top: metrics.row_at(y).min(last_row),
            left: metrics.col_at(x).min(MAX_COLS - 1),
            bottom: last_row,
            right: last_col.min(MAX_COLS - 1),
        };
        let options = Options {
            gridlines: !self.book.sheets[self.index].hide_gridlines,
            comments: true,
            pixel: Some(1.0 / scale),
        };
        let mut ops = Vec::new();
        self.paint(|painter| painter.draw(area, options, &mut ops))?;
        let mut page = Page::new(width as f32, height as f32);
        page.ops.push(Op::Group {
            transform: Transform::from_translate(
                (metrics.x(area.left) - x) as f32,
                (metrics.y(area.top) - y) as f32,
            ),
            clip: None,
            opacity: 1.0,
            ops,
        });
        let options = RasterOptions {
            scale: scale as f32,
            max_side: 4096,
        };
        rasterize(&page, options)
    }

    /// Draws one chart, picture, or shape by itself, no wider or higher than `max_side` pixels.
    pub fn draw_drawing(
        &mut self,
        index: usize,
        scale: f64,
        max_side: u32,
    ) -> Result<RasterPage, String> {
        let book = self.book.clone();
        let drawing = book.sheets[self.index].drawings.get(index);
        let drawing = drawing.ok_or("The drawing is missing.")?;
        let (_, _, width, height) = drawing_rect(&self.metrics, &drawing.anchor);
        let (width, height) = (width as f32, height as f32);
        let rect = Rect::new(0.0, 0.0, width, height);
        let mut page = Page::new(width, height);
        page.background = Color {
            a: 0,
            ..Color::WHITE
        };
        page.ops = self.paint(|painter| painter.drawing(drawing, rect))?;
        if page.ops.is_empty() {
            return Err("This drawing cannot be shown as a picture.".into());
        }
        let options = RasterOptions {
            scale: scale as f32,
            max_side,
        };
        rasterize(&page, options)
    }

    fn paint<T>(&mut self, work: impl FnOnce(&mut Painter) -> T) -> Result<T, String> {
        let mut drawings = self.book.sheets[self.index].drawings.iter();
        let has_pictures = drawings.any(|d| matches!(d.kind, DrawingKind::Picture { .. }));
        let mut package = (self.book.kind == FileKind::Xlsx && has_pictures)
            .then(|| Package::open(&self.bytes))
            .transpose()?;
        let mut painter = Painter {
            looks: Looks::with_facts(&self.book, self.index, self.facts.clone()),
            metrics: self.metrics.clone(),
            package: package.as_mut(),
            pictures: &mut self.pictures,
            notes: &mut self.notes,
        };
        Ok(work(&mut painter))
    }
}
