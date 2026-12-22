//! `sheet_read`, `sheet_edit`, `sheet_create`, and `sheet_render`.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_office::render::PageSelection;
use cowork_office::sheets::convert::{Saved, edit_file};
use cowork_office::sheets::edit::{
    CHANGE_MACROS, EditOp, EditReport, USAGE, parse_ops, split_range, unknown_sheet,
};
use cowork_office::sheets::model::{Area, Workbook};
use cowork_office::sheets::older::{has_old_name, is_old};
use cowork_office::sheets::text::{Show, grid};
use cowork_office::sheets::vba::has_project;
use cowork_office::sheets::{describe, layout, read, write};
use serde_json::{Map, Value, json};

use super::sheet_files::embed;
use super::{
    MAX_RENDERED_PAGES, Target, create_file, file_text, rendered_pages, required_str, with_file,
    write_file,
};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy, ToolOutput, ToolResult,
};

/// Characters of cells in one answer.
const MAX_CHARS: usize = 40_000;
const MAX_MATCHES: usize = 200;
const DEFAULT_DPI: f32 = 110.0;
const FILES: &str = "Path to the spreadsheet: .xlsx, .xlsm, .xls, .xlsb, .ods, .csv, or .tsv.";

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    vec![
        Arc::new(SheetReadTool),
        Arc::new(SheetEditTool),
        Arc::new(SheetCreateTool),
        Arc::new(SheetRenderTool),
    ]
}

pub(super) fn text_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let text = args.get(key).and_then(Value::as_str).map(str::trim);
    text.filter(|s| !s.is_empty())
}

/// Splits `range` into a sheet and an area. A range may also be only a sheet's name.
fn place(args: &Map<String, Value>) -> Result<(Option<String>, Option<Area>), String> {
    let sheet = text_arg(args, "sheet").map(str::to_owned);
    let Some(range) = text_arg(args, "range") else {
        return Ok((sheet, None));
    };
    let (named, address) = split_range(range)?;
    let area = Area::parse(address).ok_or_else(|| {
        format!("\"{range}\" is not a range. Write it like \"Budget!A1:F40\" or \"Budget!A:C\".")
    })?;
    Ok((named.or(sheet), Some(area)))
}

pub(super) fn sheet_index(book: &Workbook, name: Option<&str>) -> Result<usize, String> {
    match name {
        Some(name) => book
            .sheet_index(name)
            .ok_or_else(|| unknown_sheet(name, book.sheets.iter().map(|s| s.name.as_str()))),
        None if book.sheets.len() == 1 => Ok(0),
        None => {
            let names: Vec<_> = book
                .sheets
                .iter()
                .take(30)
                .map(|s| s.name.as_str())
                .collect();
            Err(format!(
                "Say which sheet, as in \"Budget!A1:F40\". The sheets are {}.",
                names.join(", ")
            ))
        }
    }
}

/// Refuses to write over a file of an older format.
pub(super) fn keep_old(bytes: &[u8], path: &Path) -> Result<(), String> {
    let name = file_name(path);
    if is_old(bytes, &name) || has_old_name(&name) {
        return Err("This file has an older format and stays as it is. Pass 'output' with a name that ends in .xlsx, or in .xlsm to keep its macros.".into());
    }
    Ok(())
}

pub(super) fn file_name(path: &Path) -> String {
    let name = path.file_name();
    name.map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

struct SheetReadTool;

fn read_answer(book: &Workbook, args: &Map<String, Value>) -> Result<String, String> {
    let (name, area) = place(args)?;
    if let Some(query) = text_arg(args, "find") {
        let only = match (&name, area) {
            (None, None) => None,
            (name, area) => {
                let whole = Area::new((0, 0), (u32::MAX, u32::MAX));
                Some((sheet_index(book, name.as_deref())?, area.unwrap_or(whole)))
            }
        };
        return Ok(describe::find(book, query, only, MAX_MATCHES));
    }
    if name.is_none() && area.is_none() {
        return Ok(describe::overview(book));
    }
    let sheet = &book.sheets[sheet_index(book, name.as_deref())?];
    let Some(used) = sheet.used_area() else {
        return Ok(format!("Sheet \"{}\" is empty.", sheet.name));
    };
    let area = area.unwrap_or(used);
    let show = match args.get("show").and_then(Value::as_str) {
        Some("formulas") => Show::Formulas,
        Some("raw") => Show::Raw,
        _ => Show::Values,
    };
    let part = grid(book, sheet, area, show, MAX_CHARS);
    let mut out = format!("Sheet \"{}\", used range {used}. ", sheet.name);
    match part.shown {
        None => {
            let _ = writeln!(out, "{area} is empty.");
        }
        Some(shown) => {
            let _ = writeln!(
                out,
                "Cells {shown}, separated by tabs, without empty rows:\n{}",
                part.text.trim_end()
            );
            if !part.complete {
                let rest = Area {
                    top: shown.bottom + 1,
                    bottom: area.bottom.min(used.bottom),
                    ..shown
                };
                let _ = writeln!(
                    out,
                    "This answer is full. Read {rest} for the rest, or fewer columns."
                );
            }
        }
    }
    let merges: Vec<String> = sheet
        .merges
        .iter()
        .filter(|m| m.intersect(area).is_some())
        .take(100)
        .map(Area::to_string)
        .collect();
    if !merges.is_empty() {
        let _ = writeln!(out, "Merged: {}", merges.join(", "));
    }
    if args.get("formats").and_then(Value::as_bool) == Some(true) {
        out.push_str(&describe::formats(book, sheet, area));
    }
    for note in &book.notes {
        let _ = writeln!(out, "Note: {note}");
    }
    Ok(out)
}

#[async_trait]
impl BuiltinTool for SheetReadTool {
    fn name(&self) -> &str {
        "sheet_read"
    }

    fn description(&self) -> &str {
        "Read an Excel spreadsheet or workbook (.xlsx, .xlsm, .xls, .xlsb, .ods) or a CSV/TSV file. With only 'file' it lists the sheets with their size, tables, charts, errors, and first rows. With 'range' it returns cells with their addresses, as values or as formulas, and on request the formats. 'find' searches cells."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": FILES },
                "range": { "type": "string", "description": "Cells to read, such as 'Budget!A1:F40', 'Budget!A:C', or 'Budget!2:9'. Put sheet names with spaces in single quotes." },
                "sheet": { "type": "string", "description": "Sheet to read when 'range' does not name one." },
                "show": { "type": "string", "enum": ["values", "formulas", "raw"], "description": "'values' shows cells as formatted (default), 'formulas' shows formulas where there are any, and 'raw' shows stored numbers with all digits." },
                "formats": { "type": "boolean", "description": "Also list number formats, fonts, fills, borders, and column widths of the range." },
                "find": { "type": "string", "description": "Return only the cells whose text or formula contains this, in the range, the sheet, or the whole workbook." }
            },
            "required": ["file"],
            "additionalProperties": false
        })
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let answer = with_file(ctx, &file, move |bytes, path| {
            let mut answer = read_answer(&read(&bytes, &file_name(path))?, &args)?;
            let is_overview = ["range", "sheet", "find"]
                .iter()
                .all(|name| text_arg(&args, name).is_none());
            if is_overview && has_project(&bytes) {
                answer.push_str("\nThe file has macros. sheet_macros shows them.");
            }
            Ok(answer)
        });
        Ok(file_text(answer.await?))
    }
}

/// What an edit did, so that a model can check it.
pub(super) fn report_text(report: &EditReport, notes: &[String]) -> String {
    let mut out = String::new();
    let mut line = |text: &str| {
        out.push('\n');
        out.push_str(text);
    };
    const MAX_STEPS: usize = 60;
    for step in report.steps.iter().take(MAX_STEPS) {
        line(&format!("- {step}"));
    }
    if report.steps.len() > MAX_STEPS {
        line(&format!(
            "- and {} more steps",
            report.steps.len() - MAX_STEPS
        ));
    }
    if report.recalculated_total > 0 {
        const MAX_VALUES: usize = 40;
        line(&format!(
            "Formulas with a new value: {}",
            report.recalculated_total
        ));
        for change in report.recalculated.iter().take(MAX_VALUES) {
            let before = if change.before.is_empty() {
                "empty"
            } else {
                &change.before
            };
            line(&format!("  {}: {before} -> {}", change.cell, change.after));
        }
        if report.recalculated_total > MAX_VALUES {
            line("  The others can be read with sheet_read.");
        }
    }
    if !report.new_errors.is_empty() {
        line("Cells that now show an error and should be fixed:");
        for (cell, error) in report.new_errors.iter().take(40) {
            line(&format!("  {cell}: {error}"));
        }
    }
    if report.kept_total > 0 {
        line(&format!(
            "{} formulas were not calculated here and keep their last value until Excel opens the file:",
            report.kept_total
        ));
        for (cell, reason) in report.kept.iter().take(20) {
            line(&format!("  {cell}: {reason}"));
        }
    }
    for note in notes {
        line(&format!("Note: {note}"));
    }
    out
}

/// Every field that some operation has. What each operation takes is in the text of "op".
/// How a pivot table sums up a field.
fn pivot_value() -> Value {
    let text = json!({ "type": "string" });
    json!({
        "field": text, "function": text, "name": text, "show_as": text, "base_field": text,
        "base_item": { "type": ["string", "number", "boolean"] },
        "number_format": { "type": ["string", "null"] }
    })
}

fn fields() -> Value {
    let text = || json!({ "type": "string" });
    let or_null = || json!({ "type": ["string", "null"] });
    let flag = || json!({ "type": "boolean" });
    let whole = || json!({ "type": "integer", "minimum": 0 });
    let number = || json!({ "type": "number" });
    let scalar = || json!({ "type": ["string", "number", "boolean", "null"] });
    let size = || json!({ "type": ["number", "string"], "description": "A number or 'auto'." });
    let color = || json!({ "type": "string", "description": "Such as '#1F3864'." });
    let column = || json!({ "type": ["string", "integer"] });
    let texts = || json!({ "type": "array", "items": { "type": "string" } });
    let or_auto = || json!({ "type": ["number", "null"] });
    // Rows or columns of a sheet, or the fields of a pivot table.
    let lines = || json!({ "type": ["string", "integer", "array"], "items": text() });
    let looks = [
        ("number_format", or_null()),
        ("bold", flag()),
        ("italic", flag()),
        ("underline", flag()),
        ("strike", flag()),
        ("font", text()),
        ("size", number()),
        ("color", color()),
        ("fill", color()),
        ("align", text()),
        ("valign", text()),
        ("wrap", flag()),
        ("shrink", flag()),
        ("indent", whole()),
        ("rotation", json!({ "type": "integer" })),
        (
            "borders",
            json!({ "type": "object", "additionalProperties": { "type": "string" } }),
        ),
        ("script", text()),
        ("locked", flag()),
        ("hide_formula", flag()),
        ("pattern", text()),
        ("pattern_color", color()),
        (
            "gradient",
            json!({
                "type": "object",
                "properties": { "angle": number(), "colors": texts() },
                "required": ["colors"],
                "additionalProperties": false
            }),
        ),
    ];
    let look: Map<String, Value> = looks
        .into_iter()
        .map(|(name, kind)| (name.to_owned(), kind))
        .collect();
    let others = [
        (
            "range",
            json!({ "type": "string", "description": "Cells such as 'Budget!B2:C9'." }),
        ),
        (
            "sheet",
            json!({ "type": "string", "description": "The sheet, when no range names it." }),
        ),
        ("value", scalar()),
        ("value2", scalar()),
        (
            "values",
            json!({
                "type": ["array", "string"],
                "items": {
                    "type": ["array", "string", "number", "boolean", "null", "object"],
                    "items": scalar(),
                    "properties": pivot_value()
                },
                "description": "Rows of cells, the values of a pivot table, or the range or numbers of a chart series."
            }),
        ),
        (
            "cells",
            json!({ "type": "object", "additionalProperties": scalar() }),
        ),
        (
            "as_typed",
            json!({ "type": "boolean", "description": "Read text as if typed into Excel: '5%' and '$3' become numbers." }),
        ),
        (
            "what",
            json!({ "type": "string", "enum": ["all", "contents", "values", "formats", "validation"] }),
        ),
        ("from", text()),
        ("to", text()),
        ("find", text()),
        ("replace", text()),
        ("whole_cell", flag()),
        ("match_case", flag()),
        (
            "by",
            json!({
                "type": ["array", "integer"],
                "items": {
                    "type": "object",
                    "properties": {
                        "column": column(), "row": whole(), "descending": flag(), "order": texts(),
                        "fill": text(), "font_color": text(), "text_as_numbers": flag()
                    },
                    "additionalProperties": false
                },
                "description": "What to sort by, or how many levels deeper outline puts lines."
            }),
        ),
        // A flag for sort, and the text at the top of printed pages for page_setup.
        ("header", json!({ "type": ["boolean", "string"] })),
        ("footer", text()),
        (
            "at",
            json!({ "type": ["string", "integer"], "description": "A row, a column letter, or the cell where a chart starts." }),
        ),
        ("count", whole()),
        ("name", text()),
        (
            "position",
            json!({ "type": ["integer", "string"], "description": "The place of a sheet from 1, or where the labels of a chart stand." }),
        ),
        ("hidden", flag()),
        ("tab_color", color()),
        ("gridlines", flag()),
        ("active", flag()),
        ("across", flag()),
        (
            "columns",
            json!({
                "type": ["string", "integer", "array"],
                "items": {
                    "type": ["string", "object"],
                    "properties": {
                        "column": column(), "values": texts(), "dates": texts(), "blanks": flag(),
                        "where": texts(), "any": flag(), "top": whole(), "bottom": whole(),
                        "percent": flag(), "fill": text(), "font_color": text(),
                        "average": text(), "period": text(), "hide_button": flag()
                    },
                    "additionalProperties": false
                }
            }),
        ),
        ("rows", lines()),
        ("width", size()),
        ("height", size()),
        ("remove", flag()),
        ("style", json!({ "type": ["string", "integer"] })),
        (
            "rule",
            json!({ "type": "object", "properties": { "type": text() }, "required": ["type"] }),
        ),
        (
            "format",
            json!({ "type": "object", "properties": look.clone(), "additionalProperties": false }),
        ),
        ("type", text()),
        (
            "list",
            json!({ "type": ["array", "string"], "items": { "type": ["string", "number", "boolean"] } }),
        ),
        ("operator", text()),
        ("message", text()),
        ("allow_other", flag()),
        (
            "series",
            json!({
                "type": ["array", "integer"],
                "items": {
                    "type": "object",
                    "properties": { "name": text(), "values": text(), "color": color() },
                    "required": ["values"],
                    "additionalProperties": false
                },
                "description": "The data of a chart, or for format_chart the number of a series."
            }),
        ),
        (
            "categories",
            json!({ "type": ["string", "array"], "items": scalar() }),
        ),
        ("title", or_null()),
        ("x_title", or_null()),
        ("y_title", or_null()),
        ("legend", text()),
        (
            "colors",
            json!({ "type": "array", "items": { "type": ["string", "null"] } }),
        ),
        ("nth", json!({ "type": "integer", "minimum": 1 })),
        ("dx", number()),
        ("dy", number()),
        ("from_file", text()),
        ("path", text()),
        ("alt_text", text()),
        ("stacked", flag()),
        ("labels", flag()),
        ("refers_to", text()),
        ("address", json!({ "type": ["string", "null"] })),
        ("text", or_null()),
        (
            "orientation",
            json!({ "type": "string", "enum": ["portrait", "landscape"] }),
        ),
        ("paper", text()),
        ("fit_width", whole()),
        ("fit_height", whole()),
        ("scale", whole()),
        ("print_area", text()),
        ("repeat_rows", text()),
        ("repeat_columns", text()),
        ("center", flag()),
        (
            "source",
            json!({ "type": "string", "description": "The data of a pivot table: cells with a header row, or a table." }),
        ),
        ("new_name", text()),
        ("overwrite", flag()),
        ("pivot", text()),
        ("pivots", json!({ "type": "array", "items": text() })),
        ("table", text()),
        ("field", text()),
        ("slicer", text()),
        ("timeline", flag()),
        ("level", text()),
        (
            "select",
            json!({ "type": "array", "items": { "type": ["string", "number", "boolean"] } }),
        ),
        ("clear", flag()),
        ("caption", text()),
        ("show_caption", flag()),
        ("row_height", number()),
        ("filters", json!({ "type": "array", "items": text() })),
        (
            "fields",
            json!({ "type": "object", "additionalProperties": { "type": "object" }, "description": "Settings of pivot fields by name." }),
        ),
        (
            "calculated",
            json!({ "type": "object", "additionalProperties": text() }),
        ),
        ("layout", text()),
        ("total_row", flag()),
        ("total_column", flag()),
        ("subtotals", text()),
        ("repeat_labels", flag()),
        ("merge_labels", flag()),
        ("blank_lines", flag()),
        ("row_stripes", flag()),
        ("column_stripes", flag()),
        ("array", flag()),
        ("start", whole()),
        ("length", whole()),
        // Sheets, notes, and the file
        ("zoom", whole()),
        ("headings", flag()),
        ("zeros", flag()),
        ("formulas", flag()),
        ("mode", text()),
        ("corner", text()),
        ("tabs", flag()),
        ("very_hidden", flag()),
        ("password", text()),
        ("allow", texts()),
        ("subject", text()),
        ("keywords", text()),
        ("comments", text()),
        ("category", text()),
        (
            "custom",
            json!({ "type": "object", "additionalProperties": scalar() }),
        ),
        ("author", text()),
        ("visible", flag()),
        ("comment", text()),
        ("tip", text()),
        // Outlines
        ("level", whole()),
        ("collapsed", flag()),
        ("clear", flag()),
        ("show_rows", whole()),
        ("show_columns", whole()),
        ("summary_below", flag()),
        ("summary_right", flag()),
        // Tables
        ("column", text()),
        ("first_column", flag()),
        ("last_column", flag()),
        ("filter_button", flag()),
        ("totals", flag()),
        (
            "column_totals",
            json!({ "type": "object", "additionalProperties": text() }),
        ),
        // Rules for typing
        ("error", text()),
        ("error_title", text()),
        ("ignore_blank", flag()),
        ("dropdown", flag()),
        ("show_message", flag()),
        // Pages
        (
            "margins",
            json!({ "type": "object", "additionalProperties": number() }),
        ),
        ("center_vertically", flag()),
        ("black_and_white", flag()),
        ("draft", flag()),
        ("across_first", flag()),
        (
            "first_page",
            json!({ "type": ["integer", "null"], "minimum": 0 }),
        ),
        (
            "row_breaks",
            json!({ "type": "array", "items": { "type": "integer", "minimum": 1 } }),
        ),
        ("column_breaks", texts()),
        ("no_fit", flag()),
        // Shapes
        ("order", json!({ "type": ["string", "integer"] })),
        ("transparency", number()),
        ("line", text()),
        ("line_width", number()),
        ("dash", text()),
        ("start_arrow", flag()),
        ("end_arrow", flag()),
        ("flip_horizontal", flag()),
        ("flip_vertical", flag()),
        ("placement", text()),
        ("keep_ratio", flag()),
        ("link", or_null()),
        ("link_tip", text()),
        ("macro", or_null()),
        // Parts of a chart
        ("part", text()),
        ("point", whole()),
        ("trendline", whole()),
        ("add", flag()),
        ("delete", flag()),
        ("overlay", flag()),
        ("place", text()),
        ("min", or_auto()),
        ("max", or_auto()),
        ("major", or_auto()),
        ("minor", or_auto()),
        ("log", or_auto()),
        ("reversed", flag()),
        ("minor_gridlines", flag()),
        ("tick_labels", text()),
        ("ticks", text()),
        ("minor_ticks", text()),
        ("crosses", json!({ "type": ["number", "string"] })),
        ("axis", text()),
        ("smooth", flag()),
        ("marker", text()),
        ("marker_size", whole()),
        ("marker_fill", text()),
        ("show", texts()),
        ("separator", text()),
        ("period", whole()),
        ("forward", number()),
        ("backward", number()),
        ("intercept", or_auto()),
        ("equation", flag()),
        ("r_squared", flag()),
        ("stacking", text()),
        ("gap", whole()),
        ("overlap", json!({ "type": "integer" })),
        ("hole", whole()),
        ("angle", whole()),
        ("vary_colors", flag()),
        ("markers", flag()),
        ("lines", flag()),
        ("blanks", text()),
        ("hidden_cells", flag()),
    ];
    let font_parts = ["bold", "italic", "underline", "size", "color", "font"];
    let font: Map<String, Value> = font_parts
        .iter()
        .map(|name| ((*name).to_owned(), look[*name].clone()))
        .collect();
    let mut fields = look;
    fields.insert(
        "font".into(),
        json!({
            "type": ["string", "object"],
            "properties": font,
            "additionalProperties": false,
            "description": "A name, or for a part of a chart its whole font."
        }),
    );
    fields.extend(others.map(|(name, kind)| (name.to_owned(), kind)));
    Value::Object(fields)
}

fn operations_schema() -> Value {
    let mut how = String::from("The operation. How each one is written:\n");
    for (_, example, more) in USAGE {
        let _ = writeln!(how, "{example} {more}");
    }
    let names: Vec<&str> = USAGE.iter().map(|u| u.0).collect();
    let mut fields = fields();
    fields["op"] = json!({ "type": "string", "enum": names, "description": how });
    json!({
        "type": "array",
        "description": "Changes, applied in order. When one fails, nothing is changed.",
        "items": {
            "type": "object",
            "properties": fields,
            "required": ["op"],
            "additionalProperties": false
        }
    })
}

fn operations(args: &Map<String, Value>) -> ToolResult<Vec<EditOp>> {
    match args.get("operations") {
        Some(list) => {
            let ops = parse_ops(list).map_err(ToolError::InvalidArguments)?;
            // Code needs the approval that its own tool asks for.
            if ops.iter().any(|op| op.name() == CHANGE_MACROS) {
                return Err(ToolError::InvalidArguments(
                    "Use sheet_edit_macros to change macros.".into(),
                ));
            }
            Ok(ops)
        }
        None => Ok(Vec::new()),
    }
}

struct SheetEditTool;

#[async_trait]
impl BuiltinTool for SheetEditTool {
    fn name(&self) -> &str {
        "sheet_edit"
    }

    fn description(&self) -> &str {
        "Edit an Excel spreadsheet or workbook (.xlsx, .xlsm, .xls, .xlsb, .ods) or a CSV/TSV file: set cells and formulas, format, insert or delete rows and columns, sort, add sheets, tables, pivot tables, slicers, charts, pictures, conditional formatting, validation, and print settings. Formulas are recalculated, and everything else in the file stays as it is. An .xls, .xlsb, or .ods file is never changed itself: pass an 'output' that ends in .xlsx, or in .xlsm to keep its macros. Also converts, without operations: those files or a .csv to .xlsx, or a sheet to .csv."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": FILES },
                "operations": operations_schema(),
                "output": { "type": "string", "description": "Path for the result as a new file. It must not exist yet. Pass this or 'in_place'." },
                "in_place": { "type": "boolean", "description": "Change the file itself. Pass this or 'output'." },
                "sheet": { "type": "string", "description": "Sheet to save when 'output' ends in .csv or .tsv. The first visible one by default." }
            },
            "required": ["file", "operations"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        mut args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let target = Target::from_args(&args)?;
        let result = match &target {
            Target::InPlace => &file,
            Target::New(path) => path,
        };
        embed(ctx, &mut args, result).await?;
        let ops = operations(&args)?;
        let sheet = text_arg(&args, "sheet").map(str::to_owned);
        let output = match &target {
            Target::InPlace => file.clone(),
            Target::New(path) => path.clone(),
        };
        let is_in_place = matches!(target, Target::InPlace);
        let (path, answer) = write_file(ctx, &file, target, move |bytes, source| {
            if is_in_place {
                keep_old(&bytes, source)?;
            }
            let Saved {
                bytes,
                report,
                notes,
            } = edit_file(&bytes, &file_name(source), &output, &ops, sheet.as_deref())?;
            Ok((bytes, report_text(&report, &notes)))
        })
        .await?;
        Ok(file_text(format!("Saved {}{answer}", path.display())))
    }
}

struct SheetCreateTool;

/// The names of the new sheets, and the operations that fill them.
fn new_sheets(args: &Map<String, Value>) -> ToolResult<(Vec<String>, Vec<EditOp>)> {
    let invalid = |text: &str| ToolError::InvalidArguments(text.to_owned());
    let mut names = Vec::new();
    let mut fill = Vec::new();
    let mut widths = Vec::new();
    for sheet in args
        .get("sheets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = sheet
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if name.is_empty() {
            return Err(invalid("Every sheet needs a 'name'."));
        }
        names.push(name.to_owned());
        let Some(rows) = sheet
            .get("values")
            .and_then(Value::as_array)
            .filter(|r| !r.is_empty())
        else {
            continue;
        };
        fill.push(json!({ "op": "set", "sheet": name, "range": "A1", "values": rows }));
        let columns = rows
            .iter()
            .filter_map(Value::as_array)
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        if columns == 0 {
            continue;
        }
        let area = Area::new((0, 0), (rows.len() as u32 - 1, columns as u32 - 1)).to_string();
        if sheet.get("table").and_then(Value::as_bool) == Some(true) {
            fill.push(json!({ "op": "add_table", "sheet": name, "range": area }));
            fill.push(json!({ "op": "freeze", "sheet": name, "rows": 1 }));
        }
        let letters = Area::new(
            (0, 0),
            (
                cowork_office::sheets::model::MAX_ROWS - 1,
                columns as u32 - 1,
            ),
        );
        widths.push(json!({ "op": "columns", "sheet": name, "columns": letters.to_string(), "width": "auto" }));
    }
    if names.is_empty() {
        names.push("Sheet1".to_owned());
    }
    let parse = |list| parse_ops(&Value::Array(list)).map_err(ToolError::InvalidArguments);
    let mut ops = parse(fill)?;
    let own = operations(args)?;
    // Formats change how wide a value is, so widths come last, unless the caller sets widths or
    // moves the columns and sheets that they are for.
    let moved = own
        .iter()
        .any(|op| op.name().contains("column") || op.name().ends_with("_sheet"));
    if moved {
        ops.extend(parse(widths)?);
        ops.extend(own);
    } else {
        ops.extend(own);
        ops.extend(parse(widths)?);
    }
    Ok((names, ops))
}

#[async_trait]
impl BuiltinTool for SheetCreateTool {
    fn name(&self) -> &str {
        "sheet_create"
    }

    fn description(&self) -> &str {
        "Create a new Excel spreadsheet or workbook (.xlsx) or a CSV/TSV file from rows of values and formulas, with formatting, tables, charts, and several sheets. Takes the same operations as sheet_edit."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "output": { "type": "string", "description": "Path for the new file, which ends in .xlsx, .csv, or .tsv. It must not exist yet." },
                "sheets": {
                    "type": "array",
                    "description": "The sheets, in order. One empty sheet named Sheet1 by default.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "description": "At most 31 characters." },
                            "values": {
                                "type": "array",
                                "description": "Rows from A1 on. Text that starts with = is a formula, and a date such as '2026-01-31' becomes a date.",
                                "items": { "type": "array", "items": { "type": ["string", "number", "boolean", "null"] } }
                            },
                            "table": { "type": "boolean", "description": "Make the values an Excel table with a styled header, filters, and a frozen first row." }
                        },
                        "required": ["name"],
                        "additionalProperties": false
                    }
                },
                "operations": operations_schema()
            },
            "required": ["output"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        mut args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let output = required_str(&args, "output")?.to_owned();
        embed(ctx, &mut args, &output).await?;
        let (names, ops) = new_sheets(&args)?;
        let target = output.clone();
        let (path, answer) = create_file(ctx, &output, move || {
            let blank = write::blank_xlsx(&names)?;
            if ops.is_empty() && target.to_ascii_lowercase().ends_with(".xlsx") {
                return Ok((blank, String::new()));
            }
            let Saved {
                bytes,
                report,
                notes,
            } = edit_file(&blank, "new.xlsx", &target, &ops, None)?;
            Ok((bytes, report_text(&report, &notes)))
        })
        .await?;
        Ok(file_text(format!("Created {}{answer}", path.display())))
    }
}

struct SheetRenderTool;

/// Reads `3` or `2-5`.
fn page_selection(pages: Option<&str>) -> Result<PageSelection, String> {
    let Some(pages) = pages else {
        return Ok(PageSelection {
            first: 0,
            count: MAX_RENDERED_PAGES,
        });
    };
    let (first, last) = pages.split_once('-').unwrap_or((pages, pages));
    let number = |text: &str| text.trim().parse::<usize>().ok().filter(|n| *n > 0);
    match (number(first), number(last)) {
        (Some(first), Some(last)) if first <= last => Ok(PageSelection {
            first: first - 1,
            count: (last - first + 1).min(MAX_RENDERED_PAGES),
        }),
        _ => Err(format!("\"{pages}\" is not a page. Write '2' or '2-5'.")),
    }
}

#[async_trait]
impl BuiltinTool for SheetRenderTool {
    fn name(&self) -> &str {
        "sheet_render"
    }

    fn description(&self) -> &str {
        "See an Excel spreadsheet, workbook, or CSV file as pictures, with its formatting, charts, and conditional formats, to check how it looks. Draws a range such as 'Budget!A1:H40' or a whole sheet with row and column headings, or the pages as they print. At most 8 pictures a call."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": FILES },
                "range": { "type": "string", "description": "Cells to draw, such as 'Budget!A1:H40'." },
                "sheet": { "type": "string", "description": "Sheet to draw. Without 'sheet' and 'range' the printed pages of all sheets are drawn." },
                "pages": { "type": "string", "description": "Which pictures, such as '3' or '2-5', when there are more than 8." },
                "dpi": { "type": "number", "minimum": 50, "maximum": 200, "description": "Sharpness. 110 by default." }
            },
            "required": ["file"],
            "additionalProperties": false
        })
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let invalid = ToolError::InvalidArguments;
        let (sheet, area) = place(&args).map_err(invalid)?;
        let pages =
            page_selection(text_arg(&args, "pages")).map_err(ToolError::InvalidArguments)?;
        let dpi = args
            .get("dpi")
            .and_then(Value::as_f64)
            .map_or(DEFAULT_DPI, |d| d as f32);
        let reader = ctx.clone();
        with_file(ctx, &file.clone(), move |bytes, path| {
            let name = file_name(path);
            let laid_out = if sheet.is_some() || area.is_some() {
                layout::range(&bytes, &name, sheet.as_deref(), area, pages)?
            } else {
                layout::pages(&bytes, &name, pages)?
            };
            if laid_out.pages.is_empty() {
                return Err(format!("There are only {} pages.", laid_out.total));
            }
            rendered_pages(
                &reader,
                &file,
                &laid_out,
                dpi.clamp(50.0, 200.0),
                "sheet_read",
            )
        })
        .await
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use cowork_config::ProviderName;

    use super::*;
    use crate::context::normalize_and_validate_args;

    pub(in super::super) struct Bench {
        tmp: tempfile::TempDir,
        pub(in super::super) ctx: ToolExecutionContext,
        tools: BTreeMap<String, Arc<dyn BuiltinTool>>,
    }

    impl Bench {
        pub(in super::super) fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(tmp.path()).unwrap();
            let ctx = ToolExecutionContext::new_for_tests(
                base.clone(),
                base,
                ProviderName::Openai,
                "gpt-5.4",
            );
            let tools = super::super::all_office_tools();
            let tools = tools
                .into_iter()
                .map(|t| (t.name().to_owned(), t))
                .collect();
            Self { tmp, ctx, tools }
        }

        pub(in super::super) fn path(&self, name: &str) -> std::path::PathBuf {
            fs::canonicalize(self.tmp.path()).unwrap().join(name)
        }

        async fn output(&self, tool: &str, args: Value) -> ToolResult<ToolOutput> {
            let tool = &self.tools[tool];
            let args =
                normalize_and_validate_args(&tool.input_schema(), args.as_object().unwrap())?;
            tool.execute(args, &self.ctx).await
        }

        pub(in super::super) async fn call(&self, tool: &str, args: Value) -> String {
            match self.output(tool, args).await {
                Ok(output) => output.as_text().unwrap_or_default(),
                Err(e) => format!("error: {e}"),
            }
        }
    }

    #[track_caller]
    pub(in super::super) fn has(text: &str, parts: &[&str]) {
        for part in parts {
            assert!(text.contains(part), "{part}\n---\n{text}");
        }
    }

    /// Opening a file on another computer signs in there, so a path that is not allowed must be
    /// refused before that. Files that do not exist show which of the two comes first.
    #[tokio::test]
    async fn paths_that_are_not_allowed_are_refused_before_they_are_opened() {
        let bench = Bench::new();
        for (tool, args) in [
            ("doc_read", json!({ "file": "../none/a.docx" })),
            ("sheet_read", json!({ "file": "../none/a.xlsx" })),
            ("slides_read", json!({ "file": "../none/a.pptx" })),
            (
                "slides_edit",
                json!({ "file": "a.pptx", "in_place": true, "operations": [
                    { "op": "copy_slides", "from_file": "../none/b.pptx", "all": true },
                ] }),
            ),
            (
                "office_to_pdf",
                json!({ "file": "../none/a.docx", "output": "a.pdf" }),
            ),
        ] {
            let answer = bench.call(tool, args).await;
            has(
                &answer,
                &["Read access outside configured readRoots is blocked"],
            );
        }
    }

    #[tokio::test]
    async fn a_workbook_is_created_read_edited_and_drawn() {
        let bench = Bench::new();
        let made = bench.call("sheet_create", json!({
            "output": "costs.xlsx",
            "sheets": [
                { "name": "Costs", "table": true, "values": [["Item", "Amount"], ["Rent", 1200], ["Power", 80.5]] },
                { "name": "Summary", "values": [["Total", "=SUM(Costs!B2:B3)"]] }
            ],
            "operations": [{ "op": "format", "range": "Costs!B2:B3", "number_format": "#,##0.00" }]
        })).await;
        has(&made, &["Created ", "costs.xlsx"]);

        let all = bench
            .call("sheet_read", json!({ "file": "costs.xlsx" }))
            .await;
        has(
            &all,
            &[
                "Untrusted",
                "Sheet \"Costs\": A1:B3",
                "(Item, Amount)",
                "Sheet \"Summary\"",
                "1280.5",
            ],
        );
        let part = bench
            .call(
                "sheet_read",
                json!({ "file": "costs.xlsx", "range": "Costs!A2:B3", "formats": true }),
            )
            .await;
        has(&part, &["2\tRent\t1,200.00", "number_format \"#,##0.00\""]);
        let formulas = bench
            .call(
                "sheet_read",
                json!({ "file": "costs.xlsx", "sheet": "Summary", "show": "formulas" }),
            )
            .await;
        has(&formulas, &["=SUM(Costs!B2:B3)"]);

        let before = fs::read(bench.path("costs.xlsx")).unwrap();
        let edited = bench
            .call(
                "sheet_edit",
                json!({
                    "file": "costs.xlsx", "output": "new.xlsx",
                    "operations": [{ "op": "set", "range": "Costs!B2", "value": 1300 }]
                }),
            )
            .await;
        has(&edited, &["Saved ", "Summary!B1: 1280.5 -> 1380.5"]);
        assert_eq!(fs::read(bench.path("costs.xlsx")).unwrap(), before);

        // An error in the second operation also undoes the first one.
        let failed = bench.call("sheet_edit", json!({
            "file": "costs.xlsx", "in_place": true,
            "operations": [{ "op": "set", "range": "Costs!B2", "value": 1 }, { "op": "delete_sheet", "sheet": "Nope" }]
        })).await;
        has(&failed, &["error", "Nope", "Costs"]);
        assert_eq!(fs::read(bench.path("costs.xlsx")).unwrap(), before);

        // null empties a cell, also inside of rows.
        bench
            .call(
                "sheet_edit",
                json!({
                    "file": "new.xlsx", "in_place": true,
                    "operations": [{ "op": "set", "range": "Costs!A3", "values": [[null, 7]] }]
                }),
            )
            .await;
        let row = bench
            .call(
                "sheet_read",
                json!({ "file": "new.xlsx", "range": "Costs!A3:B3" }),
            )
            .await;
        assert!(!row.contains("Power") && row.contains("7.00"), "{row}");

        for args in [
            json!({ "file": "costs.xlsx" }),
            json!({ "file": "costs.xlsx", "range": "Costs!A1:B3", "dpi": 60 }),
        ] {
            let ToolOutput::Content(parts) = bench.output("sheet_render", args).await.unwrap()
            else {
                panic!("pictures")
            };
            assert!(
                parts
                    .iter()
                    .any(|p| matches!(p, cowork_inference::ToolResultPart::Media { .. }))
            );
        }
        let none = bench
            .call(
                "sheet_render",
                json!({ "file": "costs.xlsx", "pages": "40" }),
            )
            .await;
        has(&none, &["only 2 pages"]);
    }

    #[tokio::test]
    async fn text_files_are_edited_and_converted() {
        let bench = Bench::new();
        fs::write(bench.path("a.csv"), "id;name\r\n007;Ana\r\n").unwrap();
        bench
            .call(
                "sheet_edit",
                json!({
                    "file": "a.csv", "in_place": true,
                    "operations": [{ "op": "set", "range": "B2", "value": "Bea" }]
                }),
            )
            .await;
        assert_eq!(
            fs::read_to_string(bench.path("a.csv")).unwrap(),
            "id;name\r\n007;Bea\r\n"
        );
        let refused = bench
            .call(
                "sheet_edit",
                json!({
                    "file": "a.csv", "in_place": true,
                    "operations": [{ "op": "format", "range": "B2", "bold": true }]
                }),
            )
            .await;
        has(&refused, &["error", ".xlsx"]);
        has(
            &bench
                .call(
                    "sheet_edit",
                    json!({ "file": "a.csv", "operations": [], "output": "a.xlsx" }),
                )
                .await,
            &["Saved"],
        );
        has(
            &bench
                .call("sheet_read", json!({ "file": "a.xlsx", "range": "A2:B2" }))
                .await,
            &["007\tBea"],
        );
        let pdf = bench
            .call(
                "office_to_pdf",
                json!({ "file": "a.xlsx", "output": "a.pdf" }),
            )
            .await;
        assert!(
            fs::read(bench.path("a.pdf")).is_ok_and(|b| b.starts_with(b"%PDF")),
            "{pdf}"
        );
        let pdf = bench
            .call(
                "office_to_pdf",
                json!({ "file": "a.csv", "output": "csv.pdf" }),
            )
            .await;
        has(&pdf, &["1 page(s)"]);
        fs::write(bench.path("old.rtf"), r"{\rtf1 Hello\page There}").unwrap();
        let converted = bench
            .call(
                "office_to_pdf",
                json!({ "file": "old.rtf", "output": "old.pdf" }),
            )
            .await;
        has(&converted, &["2 page(s)"]);
        let shown = bench.call("doc_render", json!({ "file": "old.rtf" })).await;
        assert!(!format!("{shown:?}").contains("error"), "{shown:?}");
        fs::write(bench.path("old.doc"), "Hello").unwrap();
        let refused = bench
            .call(
                "office_to_pdf",
                json!({ "file": "old.doc", "output": "doc.pdf" }),
            )
            .await;
        has(&refused, &["error"]);
        assert!(!bench.path("doc.pdf").exists());
    }

    #[tokio::test]
    async fn a_file_for_a_pivot_table_is_read_with_the_checks_for_files() {
        let bench = Bench::new();
        bench.call("sheet_create", json!({ "output": "s.xlsx", "sheets": [{ "name": "Data", "values": [["Region", "Sales"], ["North", 10]] }] })).await;
        fs::write(bench.path("new.csv"), "Region,Sales\nNorth,7\n").unwrap();
        let refresh = async |file: &str| {
            let operations = json!([
                { "op": "create_pivot", "source": "Data!A1:B2", "sheet": "Sums", "rows": ["Region"], "values": ["Sales"] },
                { "op": "refresh_pivot", "name": "PivotTable1", "from_file": file }
            ]);
            let args = json!({ "file": "s.xlsx", "in_place": true, "operations": operations });
            bench.call("sheet_edit", args).await
        };
        // The file arrives, and this pivot table has no use for it.
        has(&refresh("new.csv").await, &["error", "is in this workbook"]);
        let missing = refresh("missing.csv").await;
        has(&missing, &["error", "missing.csv"]);
    }

    #[tokio::test]
    async fn a_pivot_table_is_made_described_and_refreshed() {
        let bench = Bench::new();
        bench.call("sheet_create", json!({ "output": "s.xlsx", "sheets": [{ "name": "Data", "values": [["Region", "Sales"], ["North", 10], ["South", 20], ["North", 5]] }] })).await;
        let edit = async |operations: Value| {
            let args = json!({ "file": "s.xlsx", "in_place": true, "operations": operations });
            bench.call("sheet_edit", args).await
        };
        let made = edit(json!([{ "op": "create_pivot", "source": "Data!A1:B4", "sheet": "Sums", "rows": ["Region"], "values": ["Sales"] }])).await;
        has(&made, &["Created the pivot table", "Sums!A3:B6"]);
        let overview = bench.call("sheet_read", json!({ "file": "s.xlsx" })).await;
        has(
            &overview,
            &["Pivot table: \"PivotTable1\" A3:B6; source Data!A1:B4; rows \"Region\""],
        );
        let refused = edit(json!([{ "op": "set", "range": "Sums!B4", "value": 1 }])).await;
        has(
            &refused,
            &["error", "part of the pivot table \"PivotTable1\""],
        );
        edit(json!([{ "op": "set", "range": "Data!B2", "value": 100 }, { "op": "refresh_pivot" }]))
            .await;
        let read = bench
            .call(
                "sheet_read",
                json!({ "file": "s.xlsx", "range": "Sums!A3:B6" }),
            )
            .await;
        has(&read, &["North\t105", "Grand Total\t125"]);
    }

    #[tokio::test]
    async fn wrong_calls_say_how_to_fix_them() {
        let bench = Bench::new();
        bench.call("sheet_create", json!({ "output": "b.xlsx", "sheets": [{ "name": "One", "values": [[1]] }, { "name": "Two" }] })).await;
        for (tool, args, part) in [
            (
                "sheet_read",
                json!({ "file": "b.xlsx", "range": "A1" }),
                "One, Two",
            ),
            (
                "sheet_read",
                json!({ "file": "b.xlsx", "range": "Three!A1" }),
                "One",
            ),
            (
                "sheet_read",
                json!({ "file": "b.xlsx", "range": "One!A0:zz" }),
                "Write it like",
            ),
            (
                "sheet_edit",
                json!({ "file": "b.xlsx", "in_place": true, "operations": [{ "op": "clear" }] }),
                "It is written like this",
            ),
            (
                "sheet_edit",
                json!({ "file": "b.xlsx", "operations": [] }),
                "in_place",
            ),
            (
                "sheet_render",
                json!({ "file": "b.xlsx", "pages": "x" }),
                "Write '2' or '2-5'",
            ),
            (
                "sheet_create",
                json!({ "output": "b.xlsx" }),
                "already exists",
            ),
        ] {
            let answer = bench.call(tool, args.clone()).await;
            assert!(
                answer.contains("error") && answer.contains(part),
                "{args}: {answer}"
            );
        }
    }

    #[tokio::test]
    async fn charts_and_pictures_are_copied_between_files() {
        let bench = Bench::new();
        let page = cowork_office::render::RasterPage {
            width: 4,
            height: 2,
            rgba: vec![255; 32],
        };
        let png = cowork_office::render::encode_png(&page).unwrap();
        fs::write(bench.path("logo.png"), png).unwrap();
        fs::create_dir(bench.path("sub")).unwrap();
        let made = bench.call("sheet_create", json!({
            "output": "my costs.xlsx",
            "sheets": [{ "name": "Costs", "values": [["Item", "Amount"], ["Rent", 1200], ["Power", 80.5]] }],
            "operations": [
                { "op": "add_chart", "sheet": "Costs", "type": "column", "range": "A1:B3", "at": "D2" },
                { "op": "add_picture", "path": "logo.png", "at": "Costs!A8" }
            ]
        })).await;
        has(&made, &["Added \"Picture 1\" at Costs!A8"]);
        for (output, address) in [
            ("b.xlsx", "Target=\"my%20costs.xlsx\""),
            ("sub/c.xlsx", "Target=\"file:///"),
        ] {
            let copied = bench.call("sheet_create", json!({
                "output": output,
                "operations": [
                    { "op": "copy_drawing", "from_file": "my costs.xlsx", "name": "Chart 1", "to": "Sheet1!B2" },
                    { "op": "copy_drawing", "from_file": "my costs.xlsx", "name": "Picture 1", "to": "Sheet1!B30", "dx": 4 }
                ]
            })).await;
            has(
                &copied,
                &[
                    "Added \"Chart 1\" at Sheet1!B2",
                    "stay in my costs.xlsx",
                    "Added \"Picture 1\"",
                ],
            );
            let bytes = fs::read(bench.path(output)).unwrap();
            let part = "xl/externalLinks/_rels/externalLink1.xml.rels";
            let links = cowork_office::sheets::part_bytes(&bytes, part).unwrap();
            assert!(
                String::from_utf8(links).unwrap().contains(address),
                "{address}"
            );
        }
        for (op, part) in [
            (
                json!({ "op": "add_picture", "path": "no.png", "at": "A1" }),
                "no.png",
            ),
            (
                json!({ "op": "add_picture", "path": "/etc/hosts", "at": "A1" }),
                "readRoots",
            ),
            (
                json!({ "op": "copy_drawing", "from_file": "my costs.xlsx", "name": "Chart 9", "to": "A1" }),
                "Chart 1, Picture 1",
            ),
            (
                json!({ "op": "copy_drawing", "from_file": "my costs.xlsx", "name": "Chart 1" }),
                "Give the cell",
            ),
        ] {
            let answer = bench
                .call(
                    "sheet_edit",
                    json!({ "file": "b.xlsx", "in_place": true, "operations": [op] }),
                )
                .await;
            assert!(
                answer.contains("error") && answer.contains(part),
                "{answer}"
            );
        }
    }

    #[test]
    fn the_schema_has_every_field_of_the_engine() {
        let schema = operations_schema();
        let known = &schema["items"]["properties"];
        let mut missing = std::collections::BTreeSet::new();
        for (name, example, _) in USAGE {
            // The engine answers a field that it does not know with the ones that it knows.
            let mut op: Value = serde_json::from_str(example).unwrap();
            op["no_such_field"] = json!(1);
            let error = parse_ops(&json!([op])).unwrap_err();
            let error = error.split(". It is written").next().unwrap();
            let expected = error.split("expected").nth(1).expect(name);
            let fields = expected.split('`').skip(1).step_by(2);
            missing.extend(fields.filter(|f| known.get(f).is_none()).map(str::to_owned));
        }
        // The tool itself reads the picture and fills in its data.
        for own in ["op", "data"] {
            missing.remove(own);
        }
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn the_schema_accepts_every_example() {
        let schema = SheetEditTool.input_schema();
        for (name, example, _) in USAGE {
            let example: Value = serde_json::from_str(example).unwrap();
            let args = json!({ "file": "a.xlsx", "in_place": true, "operations": [example] });
            normalize_and_validate_args(&schema, args.as_object().unwrap())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}
