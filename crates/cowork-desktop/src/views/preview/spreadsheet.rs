//! Interactive spreadsheet preview renderer powered by `rune_kit::Table`.

#[path = "sheet_editor.rs"]
pub(super) mod editor;

use std::borrow::Cow;
use std::cell::{Cell as SharedCell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{Align, El, ScrollSpec, col, el, icon, memo, row, text};
use rune_kit::{Cell, ControlSize, Kit, SegmentedControl, Table, TableColumn, TableStyle};

use super::decoder::looks_numeric_text;
use super::state::{SpreadsheetCellAlign, SpreadsheetPreviewData, SpreadsheetSheetData};
use crate::state::{AppState, FilePreviewState};
use crate::theme::{ThemeTokens, layout};
use crate::views::base;
use crate::views::chat::icons;

const ROW_INDEX_COL_ID: &str = "__row";
const ROW_INDEX_WIDTH: f32 = 44.0;
const MIN_COLUMN_WIDTH: f32 = 64.0;
const MAX_COLUMN_WIDTH: f32 = 360.0;
const MAX_RAW_CSV_LINE_CACHE_ENTRIES: usize = 4;

type CsvLineRanges = Arc<Vec<(usize, usize)>>;

#[derive(Clone)]
struct CachedCsvLines {
    rev: u64,
    raw: Arc<str>,
    ranges: CsvLineRanges,
}

#[derive(Default)]
struct RawCsvLineCacheState {
    next_rev: u64,
    entries: HashMap<(u64, usize), CachedCsvLines>,
}

thread_local! {
    static RAW_CSV_LINE_CACHE: RefCell<RawCsvLineCacheState> =
        RefCell::new(RawCsvLineCacheState::default());
}

/// Fast O(1) bucket hash for raw CSV buffers (always paired with exact string equality on lookup).
fn fast_text_fingerprint(raw: &str) -> u64 {
    let bytes = raw.as_bytes();
    let mut h = DefaultHasher::new();
    bytes.len().hash(&mut h);
    if bytes.len() <= 1024 {
        bytes.hash(&mut h);
    } else {
        bytes[..512].hash(&mut h);
        let mid = bytes.len() / 2;
        bytes[mid.saturating_sub(128)..(mid + 128).min(bytes.len())].hash(&mut h);
        bytes[bytes.len() - 512..].hash(&mut h);
    }
    h.finish()
}

/// Indexes line byte ranges `(start, end)` once per exact raw CSV string so Raw CSV mode
/// virtualizes by line safely without hash-collision slicing bugs.
fn cached_csv_line_ranges(raw: &str) -> CachedCsvLines {
    let key = (fast_text_fingerprint(raw), raw.len());
    RAW_CSV_LINE_CACHE.with(|slot| {
        let mut state = slot.borrow_mut();
        if let Some(existing) = state.entries.get(&key)
            && existing.raw.as_ref() == raw
        {
            return existing.clone();
        }
        if state.entries.len() >= MAX_RAW_CSV_LINE_CACHE_ENTRIES {
            state.entries.clear();
        }
        let bytes = raw.as_bytes();
        let mut ranges = Vec::new();
        if !bytes.is_empty() {
            let mut line_start = 0usize;
            for (idx, &b) in bytes.iter().enumerate() {
                if b == b'\n' {
                    let line_end = if idx > line_start && bytes[idx - 1] == b'\r' {
                        idx - 1
                    } else {
                        idx
                    };
                    ranges.push((line_start, line_end));
                    line_start = idx + 1;
                }
            }
            if line_start < bytes.len() {
                let mut line_end = bytes.len();
                if line_end > line_start && bytes[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                ranges.push((line_start, line_end));
            }
        }
        state.next_rev = state.next_rev.wrapping_add(1).max(1);
        let entry = CachedCsvLines {
            rev: state.next_rev,
            raw: Arc::from(raw),
            ranges: Arc::new(ranges),
        };
        state.entries.insert(key, entry.clone());
        entry
    })
}

/// Zero-allocation decimal parser for `c{N}` spreadsheet column identifiers.
#[inline]
fn parse_col_index(col_id: &str) -> Option<usize> {
    let bytes = col_id.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'c' {
        return None;
    }
    let mut idx: usize = 0;
    for &b in &bytes[1..] {
        if !b.is_ascii_digit() {
            return None;
        }
        idx = idx.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(idx)
}

fn spreadsheet_memo_version(
    s: &AppState,
    preview: &FilePreviewState,
    data: &SpreadsheetPreviewData,
    active_idx: usize,
    raw_csv_rev: Option<u64>,
    t: &ThemeTokens,
) -> u64 {
    let mut h = DefaultHasher::new();
    (
        t.dark,
        t.accent.r.to_bits(),
        t.accent.g.to_bits(),
        t.accent.b.to_bits(),
        t.panel_bg.r.to_bits(),
        t.border_muted.a.to_bits(),
        s.effective_reduced_transparency(),
        s.effective_high_contrast(),
        s.effective_reduce_motion(),
        s.desktop_settings.motion_style,
        s.ui_scale.to_bits(),
    )
        .hash(&mut h);
    (
        preview.workspace_id.as_str(),
        preview.path.as_str(),
        preview.truncated,
        preview.content.is_some(),
        raw_csv_rev,
    )
        .hash(&mut h);
    (
        data.format.as_str(),
        data.total_sheets,
        data.sheets_truncated,
        data.max_rows_cap,
        data.max_cols_cap,
        data.max_cells_cap,
        data.sheets.len(),
        active_idx,
        s.preview_ui.raw_csv_mode,
        s.preview_ui.table_rev,
    )
        .hash(&mut h);
    // Native reads update table_rev whenever a worksheet snapshot is
    // installed. Editing a formula is independent of the virtualized grid.
    // A version also identifies in-place preview replacements from a watcher.
    if let Some(version) = &data.file_version {
        version.hash(&mut h);
    } else {
        for sheet in &data.sheets {
            (
                sheet.name.as_str(),
                sheet.headers.len(),
                sheet.rows.len(),
                sheet.total_rows,
                sheet.total_cols,
                sheet.start_row,
                sheet.start_col,
                sheet.rows_truncated,
                sheet.cols_truncated,
                sheet.cells_truncated,
            )
                .hash(&mut h);
        }
        if let Some(sheet) = data.sheets.get(active_idx) {
            sheet.headers.hash(&mut h);
            sheet.col_widths.hash(&mut h);
            for align in &sheet.col_alignments {
                matches!(align, SpreadsheetCellAlign::Right).hash(&mut h);
            }
            let row_len = sheet.rows.len();
            if row_len <= 16 {
                for r in &sheet.rows {
                    r.hash(&mut h);
                }
            } else {
                for step in 0..16 {
                    let idx = (step * (row_len - 1)) / 15;
                    sheet.rows[idx].hash(&mut h);
                }
            }
        }
    }
    h.finish()
}

fn active_sheet_from_state<'a>(
    s: &'a AppState,
    data: &'a SpreadsheetPreviewData,
) -> Option<&'a SpreadsheetSheetData> {
    if data.sheets.is_empty() {
        return None;
    }
    let idx = s.preview_ui.active_sheet.min(data.sheets.len() - 1);
    data.sheets.get(idx)
}

fn active_sheet_on_app(s: &AppState) -> Option<&SpreadsheetSheetData> {
    let sp = s
        .active_file_preview
        .as_ref()
        .and_then(|p| p.spreadsheet.as_ref())?;
    if sp.sheets.is_empty() {
        return None;
    }
    let idx = s.preview_ui.active_sheet.min(sp.sheets.len() - 1);
    sp.sheets.get(idx)
}

fn sheet_row_count(s: &AppState) -> usize {
    active_sheet_on_app(s).map_or(0, |sheet| sheet.rows.len())
}

fn sheet_row_id(_s: &AppState, i: usize) -> Cow<'_, str> {
    Cow::Owned(format!("r{i}"))
}

/// Renders the spreadsheet preview body inside `inline-file-preview`.
pub fn render_spreadsheet_preview(
    s: &AppState,
    preview: &FilePreviewState,
    data: &SpreadsheetPreviewData,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let active_idx = if data.sheets.is_empty() {
        0
    } else {
        s.preview_ui.active_sheet.min(data.sheets.len() - 1)
    };
    let raw_csv_cache = if data.format == "CSV"
        && s.preview_ui.raw_csv_mode
        && let Some(raw_text) = preview.content.as_deref()
    {
        Some(cached_csv_line_ranges(raw_text))
    } else {
        None
    };
    let raw_csv_rev = raw_csv_cache.as_ref().map(|entry| entry.rev);
    let version = spreadsheet_memo_version(s, preview, data, active_idx, raw_csv_rev, t);
    let grid = memo("spreadsheet-preview-root", version, || {
        render_spreadsheet_preview_inner(s, preview, data, active_idx, raw_csv_cache, k, t)
    });
    if !s.preview_ui.raw_csv_mode
        && let Some(bar) = editor::toolbar(s, preview, data, k, t)
    {
        col()
            .w_full()
            .h_full()
            .min_h(0.)
            .grow(1.)
            .shrink()
            .child(bar)
            .child(base::hairline(t))
            .child(grid)
    } else {
        grid
    }
}

fn render_spreadsheet_preview_inner(
    s: &AppState,
    preview: &FilePreviewState,
    data: &SpreadsheetPreviewData,
    active_idx: usize,
    raw_csv_cache: Option<CachedCsvLines>,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let active_sheet = active_sheet_from_state(s, data);

    let dim_summary = if let Some(sheet) = active_sheet {
        let rows_part = if sheet.rows_truncated {
            format!("{} of {} rows", sheet.rows.len(), sheet.total_rows)
        } else {
            format!(
                "{} {}",
                sheet.total_rows,
                if sheet.total_rows == 1 { "row" } else { "rows" }
            )
        };
        let cols_part = if sheet.cols_truncated {
            format!("{} of {} cols", sheet.headers.len(), sheet.total_cols)
        } else {
            format!(
                "{} {}",
                sheet.total_cols,
                if sheet.total_cols == 1 { "col" } else { "cols" }
            )
        };
        if data.total_sheets > 1 {
            format!("{} sheets · {rows_part} · {cols_part}", data.total_sheets)
        } else {
            format!("{rows_part} · {cols_part}")
        }
    } else {
        "Empty workbook".to_string()
    };

    let mut meta_bar = row()
        .key("spreadsheet-preview-meta")
        .w_full()
        .min_h(layout::PANE_HEADER_HEIGHT)
        .pl(layout::SPACE_LG)
        .pr(layout::SPACE_SM)
        .py(4.0)
        .gap(layout::SPACE_SM)
        .center_y()
        .child(base::soft_badge(k, t, data.format.as_str()).help(preview.path.clone()))
        .child(
            text(dim_summary.clone())
                .help(dim_summary)
                .font(t.ui_small)
                .color(t.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );

    if data.format == "CSV" && preview.content.is_some() {
        let mode_idx = usize::from(s.preview_ui.raw_csv_mode);
        meta_bar = meta_bar.child(base::segmented_control(
            SegmentedControl::new(&["Table", "Raw"], Some(mode_idx))
                .label("CSV view mode")
                .fit()
                .on_pick(|s: &mut AppState, idx, tx| {
                    if !editor::can_change_selection(s) {
                        return;
                    }
                    s.preview_ui.raw_csv_mode = idx == 1;
                    tx.settle();
                }),
            k,
        ));
    }

    let mut root = col()
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(meta_bar)
        .child(base::hairline(t));

    if let Some(warning_msg) = build_cap_notice(preview, data, active_sheet) {
        root = root
            .child(
                row()
                    .key("spreadsheet-preview-cap-banner")
                    .w_full()
                    .px(layout::SPACE_LG)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .fill(base::Tone::Warning.fill(k, t))
                    .child(icon(&icons::ALERT, layout::ICON_SM).color(t.warning))
                    .child(
                        text(warning_msg)
                            .font(t.caption)
                            .color(t.warning)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            )
            .child(base::hairline(t));
    }

    if let Some(CachedCsvLines {
        raw: raw_arc,
        ranges: line_ranges,
        ..
    }) = raw_csv_cache
    {
        let line_count = line_ranges.len();
        let digits = line_count.max(1).ilog10() as usize + 1;
        let code_font = t.code;
        let text_color = t.text_base;
        let line_color = t.text_muted;
        let lines_col = col()
            .key("spreadsheet-preview-raw-csv-lines")
            .w_full()
            .padding(layout::SPACE_MD)
            .gap(layout::SPACE_XS)
            .growth(s.motion_tokens().growth_spec())
            .virtual_rows(
                line_count,
                18.0,
                |_: &AppState, i| Cow::Owned(format!("csv-raw-line-{i}")),
                move |_: &AppState, i| {
                    let line = line_ranges
                        .get(i)
                        .and_then(|&(start, end)| raw_arc.get(start..end))
                        .unwrap_or("");
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(layout::SPACE_MD)
                        .items_start()
                        .child(
                            text(format!("{:>digits$}", i + 1))
                                .font(code_font)
                                .color(line_color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(line)
                                .font(code_font)
                                .color(text_color)
                                .wrap_anywhere()
                                .selectable(true)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                },
            );
        root = root.child(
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
                .child(lines_col),
        );
        return root;
    }

    let main_area = match active_sheet {
        None => el()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .padding(20.0)
            .child(
                text("This workbook contains no worksheets.")
                    .font(t.body)
                    .color(t.text_muted),
            ),
        Some(sheet) if sheet.rows.is_empty() || sheet.headers.is_empty() => el()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .padding(20.0)
            .child(
                text(format!("Sheet \"{}\" has no cells.", sheet.name))
                    .font(t.body)
                    .color(t.text_muted),
            ),
        Some(sheet) => render_sheet_table(s, active_idx, sheet, k, t),
    };

    root = root.child(main_area);

    if data.sheets.len() > 1 {
        let mut tabs_row = row()
            .key("spreadsheet-sheet-tabs")
            .w_full()
            .h(36.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .fill(t.sidebar_bg)
            .scroll_x();

        for (idx, sheet) in data.sheets.iter().enumerate() {
            let selected = idx == active_idx;
            let btn = if selected {
                base::secondary_button(sheet.name.clone())
            } else {
                base::quiet_button(sheet.name.clone())
            }
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                if editor::can_change_selection(s) {
                    s.preview_ui.select_sheet(idx);
                }
            })
            .build(k);
            tabs_row = tabs_row.child(el().key(format!("sheet-tab-{idx}")).child(btn));
        }

        if data.sheets_truncated {
            tabs_row = tabs_row.child(
                text(format!(
                    "+{} more",
                    data.total_sheets.saturating_sub(data.sheets.len())
                ))
                .font(t.caption)
                .color(t.text_faint)
                .px(6.0),
            );
        }

        root = root.child(base::hairline(t)).child(tabs_row);
    }

    root
}

// Rune reveals a virtual row even before it mounts. On the horizontal axis
// account for the frozen index and for columns outside the mounted window.
fn reveal_cell(s: &AppState, (r, c): (usize, usize), tx: &mut rune::Tx) {
    let table = format!("spreadsheet-preview-table-s{}", s.preview_ui.active_sheet);
    tx.scroll_into_view_in(&table, format!("r{r}"));
    let viewport = format!("{table}/viewport");
    let view = Rc::new(SharedCell::new(None));
    let capture = view.clone();
    tx.read_layout(&viewport, move |_: &mut AppState, rect, _| {
        capture.set(rect)
    });
    tx.read_layout(
        format!("{viewport}/content"),
        move |s: &mut AppState, rect, tx| {
            let (Some([x, _, width, _]), Some([content_x, ..]), Some(sheet)) =
                (view.get(), rect, active_sheet_on_app(s))
            else {
                return;
            };
            let table = &s.preview_ui.table;
            let pinned = table
                .laid_out_width(ROW_INDEX_COL_ID)
                .unwrap_or(ROW_INDEX_WIDTH);
            let column_width = |i: usize| {
                let key = format!("c{i}");
                table
                    .laid_out_width(&key)
                    .or_else(|| table.column_width(&key))
                    .or_else(|| sheet.col_widths.get(i).copied().map(f32::from))
                    .unwrap_or(110.)
                    .clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
            };
            let start = (0..c).map(column_width).sum::<f32>();
            let offset = x - content_x;
            let end = start + column_width(c) + pinned;
            if start < offset {
                tx.scroll_to_x(viewport, start);
            } else if end > offset + width {
                tx.scroll_to_x(viewport, (end - width).min(start));
            }
        },
    );
}

fn render_sheet_table(
    s: &AppState,
    sheet_idx: usize,
    sheet: &SpreadsheetSheetData,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut style = TableStyle::from_kit(k);
    style.row_height = 30.0;
    style.header_height = 32.0;
    style.cell_pad = 10.0;

    let scroll_key = format!("spreadsheet-table-scroll-{sheet_idx}");
    // Until the pane has been measured, Rune assumes a full-width viewport and
    // mounts a much wider set of columns. Spend that frame on the visible rows.
    // Once the column window is known, buffer rows for smooth wheel scrolling.
    let measured = rune::memo::layout_with(&scroll_key, |_| ()).is_some();
    let (overscan, edge) = if measured { (0.625, 0.075) } else { (0.0, 0.0) };
    let mut table = Table::new(
        |s: &AppState| &s.preview_ui.table,
        |s: &mut AppState| s.preview_ui.table_mut(),
        sheet_row_count,
        sheet_row_id,
    )
    .name(format!("Spreadsheet preview: {}", sheet.name))
    .zebra(true)
    .style(style)
    // Keep every column at its own width and scroll the header with the rows when they are wider
    // than the pane, so the columns past the right edge stay reachable; pin the row index. Window
    // the unpinned columns so wide sheets only pay layout and text shaping near the viewport.
    .scroll_wide(true)
    .virtual_columns(true)
    .virtual_overscan(overscan, edge)
    .frozen_columns(1)
    .column(
        TableColumn::new(ROW_INDEX_COL_ID, "#")
            .width(ROW_INDEX_WIDTH)
            .min(40.0)
            .max(84.0)
            .align(Align::End),
    );

    // Bound the first layout pass to columns that could fit. The layout read
    // above invalidates this memo as soon as the viewport is measured, so Rune
    // gets the entire grid before the first frame is presented. A remounted
    // table (e.g. returning from Raw) can already be scrolled horizontally.
    let narrow_sheet = sheet.headers.len() <= 3;
    let table_state = &s.preview_ui.table;
    let initial_width =
        if !measured && !narrow_sheet && table_state.laid_out_width(ROW_INDEX_COL_ID).is_none() {
            use crate::views::shell::helpers::{CHAT_WITH_PREVIEW_MIN, can_split_preview};
            let primary = crate::views::shell::resolve_shell_adaptive_layout(s).primary_width;
            if !s.shell_ui.preview_maximized && can_split_preview(primary) {
                primary - CHAT_WITH_PREVIEW_MIN
            } else {
                primary
            }
        } else {
            f32::INFINITY
        };
    let mut left = ROW_INDEX_WIDTH;
    for (col_idx, header) in sheet.headers.iter().enumerate() {
        if left >= initial_width {
            break;
        }
        let base_w = sheet
            .col_widths
            .get(col_idx)
            .copied()
            .map(f32::from)
            .unwrap_or(110.0);
        left += base_w.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        let align = match sheet
            .col_alignments
            .get(col_idx)
            .copied()
            .unwrap_or_default()
        {
            SpreadsheetCellAlign::Right => Align::End,
            SpreadsheetCellAlign::Left => Align::Start,
        };
        let mut col_def = TableColumn::new(format!("c{col_idx}"), header.as_str())
            .align(align)
            .min(MIN_COLUMN_WIDTH);
        col_def = if narrow_sheet {
            col_def.flex(base_w / 110.0).min(base_w.min(120.0))
        } else {
            col_def.width(base_w).max(MAX_COLUMN_WIDTH)
        };
        table = table.column(col_def);
    }

    let (highlight, accent, hover, color, ui, code) = (
        t.accent_soft,
        t.accent,
        t.glass_hover,
        t.text_base,
        t.ui_small,
        t.code,
    );
    table = table.cell(move |s: &AppState, row_idx, col_id| {
        let Some(sheet) = active_sheet_on_app(s) else {
            return Cell::text("");
        };
        if col_id == ROW_INDEX_COL_ID {
            return Cell::text((sheet.start_row + row_idx + 1).to_string())
                .mono()
                .muted();
        }
        let Some(col_idx) = parse_col_index(col_id) else {
            return Cell::text("");
        };
        let val = sheet
            .rows
            .get(row_idx)
            .and_then(|r| r.get(col_idx))
            .map(String::as_str)
            .unwrap_or("");
        let numeric = sheet.col_alignments.get(col_idx) == Some(&SpreadsheetCellAlign::Right)
            && looks_numeric_text(val);
        let mut cell = row()
            .w_full()
            .h_full()
            .center_y()
            // Rune can deliver modifier-up and mouse-up in the same frame.
            // Remember Shift as it was when the gesture began.
            .on_drag(|s: &mut AppState, drag, _| {
                if drag.phase == rune::Phase::Down
                    && let Some(e) = &mut s.preview_ui.sheet_editor
                {
                    e.shift_pressed = drag.press_mods().shift;
                }
            })
            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                editor::select(s, row_idx, col_idx, tx.mods().shift);
                editor::focus_selection(s, tx);
                tx.settle();
            });
        if numeric {
            cell = cell.justify_end();
        }
        if let Some(e) = &s.preview_ui.sheet_editor
            && e.contains(row_idx, col_idx)
        {
            cell = cell.fill(highlight);
            if e.active(row_idx, col_idx) {
                cell = cell.key("sheet-active-cell").outline(1.5, -1.5, accent);
            }
        } else {
            cell = cell.hover_fill(hover);
        }
        if !val.is_empty() {
            cell = cell.child(
                text(val.to_owned())
                    .font(if numeric { code } else { ui })
                    .color(color)
                    .truncate()
                    .help(val.to_owned()),
            );
        }
        Cell::el(cell)
    });

    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(el().w_full().h_full().min_h(0.0).child(table.build(s, k)))
}

fn build_cap_notice(
    preview: &FilePreviewState,
    data: &SpreadsheetPreviewData,
    active_sheet: Option<&SpreadsheetSheetData>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if preview.truncated {
        parts.push("file capped at 15 MiB".to_string());
    }
    if data.sheets_truncated {
        parts.push(format!(
            "showing {} of {} sheets",
            data.sheets.len(),
            data.total_sheets
        ));
    }
    if let Some(sheet) = active_sheet {
        if sheet.rows_truncated {
            parts.push(format!(
                "showing {} of {} rows",
                sheet.rows.len(),
                sheet.total_rows
            ));
        }
        if sheet.cols_truncated {
            parts.push(format!(
                "showing {} of {} columns",
                sheet.headers.len(),
                sheet.total_cols
            ));
        }
        if sheet.cells_truncated {
            parts.push(format!("{} cell limit", data.max_cells_cap));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "Preview truncated ({}). Open in default app to inspect the full file.",
        parts.join(", ")
    ))
}
