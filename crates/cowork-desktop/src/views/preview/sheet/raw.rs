//! A text file as its lines.

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Color, El, ScrollSpec, col, row, text};

use super::SheetView;
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// The lines of a text file, found once for each version of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Lines {
    text: Arc<str>,
    ranges: Arc<[(usize, usize)]>,
}

impl Lines {
    pub fn of(bytes: &[u8]) -> Self {
        Self::of_text(cowork_office::sheets::csv::decode(bytes).into())
    }

    pub fn count(&self) -> usize {
        self.ranges.len()
    }

    pub fn of_text(text: Arc<str>) -> Self {
        let start = text.as_ptr() as usize;
        let ranges = text
            .lines()
            .map(|line| {
                let from = line.as_ptr() as usize - start;
                (from, from + line.len())
            })
            .collect();
        Self { text, ranges }
    }
}

/// The numbered lines, one of which can stand out with a color.
pub(super) fn lines(
    s: &AppState,
    lines: &Lines,
    marked: Option<(usize, Color)>,
    key: impl Fn(usize) -> String + 'static,
    t: &ThemeTokens,
) -> El {
    let Lines {
        text: whole,
        ranges,
    } = lines.clone();
    let count = ranges.len();
    let digits = count.max(1).ilog10() as usize + 1;
    let (font, ink, faint) = (t.code, t.text_base, t.text_muted);
    col()
        .w_full()
        .padding(layout::SPACE_MD)
        .gap(layout::SPACE_XS)
        .growth(s.motion_tokens().growth_spec())
        .virtual_rows(
            count,
            18.0,
            move |_: &AppState, i| Cow::Owned(key(i)),
            move |_: &AppState, i| {
                let line = ranges
                    .get(i)
                    .and_then(|&(start, end)| whole.get(start..end))
                    .unwrap_or("");
                let line_row = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(layout::SPACE_MD)
                    .items_start()
                    .child(
                        text(format!("{:>digits$}", i + 1))
                            .font(font)
                            .color(faint)
                            .a11y_hidden(),
                    )
                    .child(
                        text(line)
                            .font(font)
                            .color(ink)
                            .wrap_anywhere()
                            .selectable(true)
                            .grow(1.0)
                            .min_w(0.0),
                    );
                match marked {
                    Some((at, color)) if at == i => line_row.fill(color),
                    _ => line_row,
                }
            },
        )
}

pub(super) fn text_view(s: &AppState, v: &SheetView, t: &ThemeTokens) -> El {
    let Some(whole) = &v.raw else {
        return col().grow(1.0);
    };
    let lines = lines(s, whole, None, |i| format!("csv-raw-line-{i}"), t)
        .key("spreadsheet-preview-raw-csv-lines");
    col()
        .key("spreadsheet-preview-raw-csv")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(t.panel_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(12.0)
        .child(lines)
}
