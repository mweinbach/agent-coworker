//! `doc_read`, `doc_edit`, `doc_create`, and `doc_render`.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_office::docs::create::{self, NewDocument};
use cowork_office::docs::edit::{self, EditOptions, Edited};
use cowork_office::docs::layout::{Cache, Options, lay_out};
use cowork_office::docs::read::{self, ReadOptions};
use cowork_office::docs::{fit_file_kind, open_any, to_docx, to_text};
use cowork_office::render::PageSelection;
use serde::Deserialize as _;
use serde_json::{Map, Value, json};

use super::{
    MAX_RENDERED_PAGES, Target, create_file, file_text, rendered_pages, required_str, with_file,
    write_file,
};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy, ToolOutput, ToolResult,
};

/// Most characters of a document that one read returns.
const READ_LIMIT: usize = 30_000;
/// A document whose blocks fit in this many characters is shown whole after its outline.
const SHORT_DOCUMENT: usize = 12_000;
/// Most characters of changed blocks shown after an edit.
const PREVIEW_LIMIT: usize = 6_000;
const DEFAULT_DPI: f64 = 96.0;
const AUTHOR: &str = "Cowork";

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    vec![
        Arc::new(DocReadTool),
        Arc::new(DocEditTool),
        Arc::new(DocCreateTool),
        Arc::new(DocRenderTool),
    ]
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidArguments(message.into())
}

fn string(args: &Map<String, Value>, key: &str) -> Option<String> {
    let text = args.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn number(args: &Map<String, Value>, key: &str) -> Option<usize> {
    args.get(key)?.as_u64().map(|n| n as usize)
}

fn flag(args: &Map<String, Value>, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn extension(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The author and time of tracked changes and comments, and the pictures that go into the file.
async fn edit_options(
    ctx: &ToolExecutionContext,
    args: &Map<String, Value>,
    pictures: Vec<String>,
) -> ToolResult<EditOptions> {
    let mut loaded: HashMap<String, Arc<[u8]>> = HashMap::new();
    for path in pictures {
        if let Entry::Vacant(slot) = loaded.entry(path) {
            let bytes = with_file(ctx, slot.key(), |bytes, _| Ok(bytes)).await?;
            slot.insert(bytes.into());
        }
    }
    Ok(EditOptions {
        author: string(args, "author").unwrap_or_else(|| AUTHOR.to_owned()),
        date: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        track: args.get("track_changes").and_then(Value::as_bool),
        pictures: loaded,
    })
}

struct DocReadTool;

#[async_trait]
impl BuiltinTool for DocReadTool {
    fn name(&self) -> &str {
        "doc_read"
    }

    fn description(&self) -> &str {
        "Read a Word document (.docx, .docm): its outline, headings, paragraphs, lists, tables, headers and footers, comments, and tracked changes, with the block ids that doc_edit takes. Without a narrowing argument it returns the outline, and the blocks too when the document is short. Also reads .doc, .rtf, and .odt files the same way."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the document." },
                "block": { "type": "string", "description": "Read one block by id, or a heading by id or text together with everything under it." },
                "start": { "type": "integer", "minimum": 1, "description": "First block to read, counted from 1." },
                "count": { "type": "integer", "minimum": 1, "description": "How many blocks to read, from 'start' or 'block'." },
                "pages": { "type": "string", "description": "Read the blocks on these pages, such as '3' or '2-4'." },
                "formatting": { "type": "boolean", "description": "Also show fonts, sizes, colors, links, spacing, column widths, and the id of every paragraph inside table cells." },
                "comments": { "type": "boolean", "description": "Also show comments with their ids, below the block they are on." },
                "changes": { "type": "boolean", "description": "Also show tracked changes with their ids. The text itself always reads as if they were accepted." }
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
        let pages = string(&args, "pages")
            .map(|raw| page_range(&raw))
            .transpose()?;
        let options = ReadOptions {
            block: string(&args, "block"),
            start: number(&args, "start"),
            count: number(&args, "count"),
            pages,
            formatting: flag(&args, "formatting"),
            comments: flag(&args, "comments"),
            changes: flag(&args, "changes"),
            limit: READ_LIMIT,
        };
        let text = with_file(ctx, &file, move |bytes, path| {
            let name = path.to_string_lossy();
            let is_older = is_older(&extension(&name));
            let (docx, notes) = match open_any(&bytes) {
                // One that is too long to open with its formatting can still be read.
                Err(_) if is_older => return plain_text(&bytes, &name, &options),
                opened => opened?,
            };
            let mut head = String::new();
            if is_older {
                head.push_str("This file stays as it is: doc_edit saves changes as a new .docx.\n");
                if docx.has_macros() {
                    head.push_str("It has macros. A new file that ends in .docm keeps them, and one that ends in .docx leaves them out.\n");
                }
            }
            for note in notes {
                head.push_str(&format!("Note: {note}\n"));
            }
            let narrowed = options.block.is_some()
                || options.start.is_some()
                || options.count.is_some()
                || options.pages.is_some();
            if narrowed {
                return Ok(head + &read::blocks(&docx, &options)?);
            }
            let outline = read::outline(&docx)?;
            let blocks = read::blocks(&docx, &options)?;
            Ok(if blocks.len() <= SHORT_DOCUMENT {
                format!("{head}{outline}\n{blocks}")
            } else {
                format!(
                    "{head}{outline}\nThe document is too long to show here. Pass block (a heading), pages, or start and count to read its blocks."
                )
            })
        })
        .await?;
        Ok(file_text(text))
    }
}

/// Formats that are read as if they were a .docx, and never written.
fn is_older(extension: &str) -> bool {
    matches!(extension, "doc" | "rtf" | "odt")
}

/// Lines of a file that has no block ids.
fn plain_text(bytes: &[u8], name: &str, options: &ReadOptions) -> Result<String, String> {
    let text = to_text(bytes, name)?;
    let lines: Vec<&str> = text.lines().collect();
    let first = options.start.unwrap_or(1).max(1) - 1;
    let end = first
        .saturating_add(options.count.unwrap_or(usize::MAX))
        .min(lines.len());
    let mut out = String::new();
    let mut last = first;
    for line in lines.get(first..end).unwrap_or_default() {
        if out.len() + line.len() > options.limit && !out.is_empty() {
            break;
        }
        out.push_str(line);
        out.push('\n');
        last += 1;
    }
    let mut head = format!(
        "Text only: this file can't be opened with its blocks, or edited. Lines {}-{last} of {}.",
        (first + 1).min(lines.len()),
        lines.len()
    );
    if last < end {
        head.push_str(&format!(" Read on with start {}.", last + 1));
    }
    Ok(format!("{head}\n{out}"))
}

fn page_range(raw: &str) -> ToolResult<(usize, usize)> {
    let wrong = || {
        invalid(format!(
            "'pages' is \"{raw}\"; pass one page or a range such as '2-4'."
        ))
    };
    let mut parts = raw.split('-').map(|p| p.trim().parse::<usize>());
    let first = parts.next().and_then(Result::ok).ok_or_else(wrong)?;
    let last = match parts.next() {
        Some(last) => last.map_err(|_| wrong())?,
        None => first,
    };
    if first == 0 || last < first || parts.next().is_some() {
        return Err(wrong());
    }
    Ok((first, last))
}

/// What an edit did, and how the changed blocks read now.
fn report(edited: &Edited) -> String {
    let mut out = String::new();
    let mut changed: Vec<String> = Vec::new();
    for (index, outcome) in edited.outcomes.iter().enumerate() {
        out.push_str(&format!("{}. {}", index + 1, outcome.summary));
        if !outcome.blocks.is_empty() {
            let shown = outcome.blocks.len().min(12);
            out.push_str(&format!(" [{}", outcome.blocks[..shown].join(", ")));
            if shown < outcome.blocks.len() {
                out.push_str(&format!(", {} more", outcome.blocks.len() - shown));
            }
            out.push(']');
        }
        out.push('\n');
        changed.extend(outcome.blocks.iter().cloned());
    }
    for note in &edited.notes {
        out.push_str(&format!("Note: {note}\n"));
    }
    let preview = read::preview(&edited.docx, &changed, PREVIEW_LIMIT);
    if !preview.is_empty() {
        out.push_str(&format!("\nChanged blocks now:\n{preview}"));
    }
    out
}

struct DocEditTool;

#[async_trait]
impl BuiltinTool for DocEditTool {
    fn name(&self) -> &str {
        "doc_edit"
    }

    fn description(&self) -> &str {
        "Edit a Word document (.docx, .docm; .doc, .rtf, and .odt are saved as a new .docx): change, insert, move, or delete paragraphs, headings, lists, tables, and pictures; find and replace; formatting and styles; page setup, headers, footers, and page numbers; table of contents; footnotes; comments; and tracked changes (make, accept, reject). Get block ids from doc_read first. Operations run in order, and nothing is saved if one fails. Everything else in the file stays as it was. Check the result with doc_render."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the document." },
                "output": { "type": "string", "description": "Path for the edited copy. It must not exist yet. Pass this or in_place. For a .doc, .rtf, or .odt file, pass this with a name that ends in .docx, or in .docm to keep the macros of a .doc." },
                "in_place": { "type": "boolean", "description": "Change the file itself." },
                "operations": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The edits, in order. Ids stay valid from one operation to the next.",
                    "items": operation_schema()
                },
                "track_changes": { "type": "boolean", "description": "Record the edits as tracked changes for someone to review. By default they are recorded only when tracking is on in the document." },
                "author": { "type": "string", "description": "Name on tracked changes and comments. Default: Cowork." }
            },
            "required": ["file", "operations"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let target = Target::from_args(&args)?;
        let kind = extension(&file);
        let is_older = is_older(&kind);
        if !is_older && !matches!(kind.as_str(), "docx" | "docm" | "dotx" | "dotm") {
            return Err(invalid(
                "doc_edit changes .docx, .docm, .doc, .rtf, and .odt files.",
            ));
        }
        match &target {
            Target::New(output)
                if is_older && !matches!(extension(output).as_str(), "docx" | "docm") =>
            {
                return Err(invalid(
                    "'output' must end in .docx, or in .docm to keep macros.",
                ));
            }
            Target::New(output) if !is_older && extension(output) != kind => {
                return Err(invalid(format!(
                    "'output' must end in .{kind}, like the file."
                )));
            }
            Target::InPlace if is_older => {
                return Err(invalid(format!(
                    "A .{kind} file can't be changed itself. Pass 'output' with a new name that ends in .docx."
                )));
            }
            _ => {}
        }
        let ops = args.get("operations").unwrap_or(&Value::Null);
        let ops = edit::read_ops(ops).map_err(ToolError::InvalidArguments)?;
        let options = edit_options(ctx, &args, edit::op_images(&ops)).await?;
        let name = match &target {
            Target::New(output) => output.clone(),
            Target::InPlace => file.clone(),
        };
        let (path, answer) = write_file(ctx, &file, target, move |bytes, _| {
            let (bytes, notes) = match to_docx(&bytes) {
                Some(converted) if is_older => {
                    let converted = converted?;
                    (fit_file_kind(converted.bytes, &name)?, converted.notes)
                }
                _ => (bytes, Vec::new()),
            };
            let edited = edit::apply(&bytes, &ops, options)?;
            let mut answer = String::new();
            for note in notes {
                answer.push_str(&format!("Note: {note}\n"));
            }
            answer.push_str(&report(&edited));
            Ok((edited.bytes, answer))
        })
        .await?;
        Ok(file_text(format!("Saved {}.\n{answer}", path.display())))
    }
}

struct DocCreateTool;

#[async_trait]
impl BuiltinTool for DocCreateTool {
    fn name(&self) -> &str {
        "doc_create"
    }

    fn description(&self) -> &str {
        "Create a new Word document (.docx) such as a report, memo, letter, proposal, or contract, from Markdown or from structured blocks, in a designed look with real heading, list, and table styles, page numbers, and optional cover page, header, footer, and table of contents. Check the result with doc_render."
    }

    fn input_schema(&self) -> Value {
        let looks: Vec<&str> = create::looks().map(|l| l.0).collect();
        let about: Vec<String> = create::looks().map(|(n, a)| format!("{n}: {a}")).collect();
        json!({
            "type": "object",
            "properties": {
                "output": { "type": "string", "description": "Path for the new .docx file. It must not exist yet." },
                "markdown": { "type": "string", "description": "The contents as Markdown: headings, bold, italic, links, lists, tables, quotes, code, pictures by path, and --- for a line. Pass this or blocks. A single # heading at the top becomes the title." },
                "blocks": { "type": "array", "items": block_schema(), "description": "The contents as blocks, when Markdown is not enough. Pass this or markdown." },
                "title": { "type": "string" },
                "subtitle": { "type": "string" },
                "author": { "type": "string", "description": "Shown under the title and stored in the file." },
                "date": { "type": "string", "description": "Shown under the title, as written." },
                "look": { "type": "string", "enum": looks, "description": format!("Fonts, colors, and spacing. {}. Default: modern.", about.join("; ")) },
                "page": page_schema(),
                "header": band_schema("Text at the top of every page."),
                "footer": band_schema("Text at the bottom of every page. A page number by default; pass {} for none."),
                "cover": { "type": "boolean", "description": "Puts the title on a page of its own." },
                "table_of_contents": { "type": "boolean", "description": "Adds a table of contents after the title." }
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
        if extension(&output) != "docx" {
            return Err(invalid("'output' must end in .docx."));
        }
        args.remove("output");
        let spec = NewDocument::deserialize(Value::Object(args))
            .map_err(|e| invalid(format!("The document is not valid: {e}")))?;
        let options = edit_options(ctx, &Map::new(), create::pictures(&spec)).await?;
        let (path, answer) = create_file(ctx, &output, move || {
            let made = create::create(&spec, options)?;
            let mut answer = read::outline(&made.docx)?;
            for note in &made.notes {
                answer.push_str(&format!("Note: {note}\n"));
            }
            Ok((made.bytes, answer))
        })
        .await?;
        Ok(file_text(format!("Created {}.\n{answer}", path.display())))
    }
}

struct DocRenderTool;

#[async_trait]
impl BuiltinTool for DocRenderTool {
    fn name(&self) -> &str {
        "doc_render"
    }

    fn description(&self) -> &str {
        "Show pages of a Word document (.docx, .docm) as pictures, to check layout, page breaks, tables, and pictures. Also shows .doc, .rtf, and .odt files. At most 8 pages per call."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the document." },
                "pages": { "type": "string", "description": "Pages counted from 1, such as '1-3,5' or '2-last'. Default: the first 4." },
                "dpi": { "type": "number", "minimum": 36, "maximum": 200, "description": "Resolution. Default: 96. Use 150 or more to check small details." },
                "changes": { "type": "boolean", "description": "Mark tracked changes in color instead of showing the pages as if they were accepted." }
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
        let pages = string(&args, "pages");
        let show_changes = flag(&args, "changes");
        let dpi = args
            .get("dpi")
            .and_then(Value::as_f64)
            .unwrap_or(DEFAULT_DPI);
        let dpi = dpi.clamp(36.0, 200.0) as f32;
        let context = ctx.clone();
        let name = file.clone();
        with_file(ctx, &file, move |bytes, _| {
            let (docx, notes) = open_any(&bytes)?;
            let mut cache = Cache::default();
            let mut lay = |pages| {
                let options = Options {
                    pages,
                    show_changes,
                    ..Options::default()
                };
                lay_out(&docx, options, &mut cache)
            };
            let first = PageSelection { first: 0, count: 4 };
            let mut laid_out = match pages.as_deref() {
                None => lay(first)?.into_laid_out(),
                Some(raw) => {
                    let total = lay(PageSelection { first: 0, count: 0 })?.total;
                    let chosen = reader_core::parse_page_range(raw, total)
                        .map_err(|_| {
                            format!("'pages' is \"{raw}\", but the document has {total} page(s). Pass pages such as '1-3,5' or '2-last'.")
                        })?;
                    if chosen.len() > MAX_RENDERED_PAGES {
                        return Err(format!(
                            "That is {} pages; doc_render draws at most {MAX_RENDERED_PAGES} per call.",
                            chosen.len()
                        ));
                    }
                    let mut all: Option<cowork_office::render::LaidOut> = None;
                    for index in chosen {
                        let one = lay(PageSelection::one(index))?.into_laid_out();
                        match &mut all {
                            Some(all) => {
                                all.pages.extend(one.pages);
                                all.notes.extend(one.notes);
                            }
                            None => all = Some(one),
                        }
                    }
                    let mut all = all.ok_or("'pages' names no page.")?;
                    all.notes.sort();
                    all.notes.dedup();
                    all
                }
            };
            laid_out.notes.extend(notes);
            rendered_pages(&context, &name, &laid_out, dpi, "doc_read")
        })
        .await
    }
}

// --- Schemas -------------------------------------------------------------------------------

fn text_format(description: &str, extra: Option<(&str, Value)>) -> Value {
    let on = json!({ "type": "boolean" });
    let mut properties = json!({
        "bold": on, "italic": on, "underline": on, "strike": on,
        "superscript": on, "subscript": on, "small_caps": on, "all_caps": on,
        "code": { "type": "boolean", "description": "Monospaced, like program code." },
        "color": { "type": "string", "description": "RRGGBB, or none." },
        "highlight": { "type": "string", "enum": ["none", "yellow", "green", "cyan", "magenta", "blue", "red", "darkBlue", "darkCyan", "darkGreen", "darkMagenta", "darkRed", "darkYellow", "darkGray", "lightGray", "black", "white"] },
        "font": { "type": "string" },
        "size": { "type": "number", "minimum": 1, "maximum": 1638, "description": "Points." },
        "link": { "type": "string", "description": "A web address, #bookmark, or none." },
        "style": { "type": "string", "description": "A character style by name." },
        "clear": { "type": "boolean", "description": "Removes other direct formatting first." }
    });
    let mut required = Vec::new();
    if let Some((name, schema)) = extra {
        properties[name] = schema;
        required.push(name.to_owned());
    }
    json!({
        "type": "object",
        "description": description,
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn runs(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "items": text_format("Text and its formatting.", Some(("text", json!({ "type": "string" }))))
    })
}

/// Runs where the fields are already described nearby.
fn more_runs() -> Value {
    json!({
        "type": "array",
        "description": "Formatted text, with the fields of runs above.",
        "items": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] }
    })
}

fn align(description: &str) -> Value {
    json!({ "type": "string", "enum": ["left", "center", "right", "justify"], "description": description })
}

fn border(sides: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "sides": { "type": "array", "items": { "type": "string", "enum": ["top", "bottom", "left", "right", "inside_h", "inside_v"] }, "description": sides },
            "style": { "type": "string", "enum": ["single", "double", "dashed", "dotted", "thick", "none"] },
            "color": { "type": "string", "description": "RRGGBB." },
            "width": { "type": "number", "description": "Points." }
        },
        "additionalProperties": false
    })
}

fn paragraph_format() -> Value {
    let points = json!({ "type": "number", "description": "Points." });
    let on = json!({ "type": "boolean" });
    json!({
        "type": "object",
        "description": "Paragraph settings. Fields left out stay as they are.",
        "properties": {
            "style": { "type": "string", "description": "A paragraph style by name, such as Normal, Title, Heading 1 to Heading 6, Quote, Caption, or one from doc_read. Known styles are added when missing." },
            "align": align("Alignment."),
            "space_before": points, "space_after": points,
            "line_spacing": { "type": "number", "description": "A multiple of single spacing, such as 1.15." },
            "indent_left": points, "indent_right": points,
            "first_line": { "type": "number", "description": "First-line indent in points; negative for a hanging indent." },
            "keep_with_next": on, "keep_together": on, "page_break_before": on, "right_to_left": on,
            "shading": { "type": "string", "description": "RRGGBB, or none." },
            "border": border("All four sides when left out."),
            "tabs": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "position": { "type": "number", "description": "Points from the left margin." },
                        "align": { "type": "string", "enum": ["left", "center", "right", "decimal"] },
                        "leader": { "type": "string", "enum": ["dot", "hyphen", "underscore"] }
                    },
                    "required": ["position"],
                    "additionalProperties": false
                }
            },
            "clear": { "type": "boolean", "description": "Removes other direct settings first." }
        },
        "additionalProperties": false
    })
}

fn cell_look() -> Value {
    json!({
        "fill": { "type": "string", "description": "RRGGBB, or none." },
        "align": align("Alignment of the text."),
        "vertical_align": { "type": "string", "enum": ["top", "center", "bottom"] },
        "border": border("All four sides when left out."),
        "text_format": { "type": "object", "description": "Formatting for all text in the cell, with the fields of runs except text." }
    })
}

/// A cell of a new table, row, or column.
fn cell(short: bool) -> Value {
    if short {
        return json!({ "type": ["string", "number", "object", "null"], "description": "Text, or an object as in a table block's rows." });
    }
    let mut properties = cell_look();
    properties["text"] = json!({ "type": ["string", "number"] });
    properties["runs"] = more_runs();
    properties["column_span"] =
        json!({ "type": "integer", "minimum": 1, "description": "Columns that the cell covers." });
    properties["row_span"] = json!({ "type": "integer", "minimum": 1, "description": "Rows that the cell covers. Leave the covered cells out of the rows below." });
    json!({
        "anyOf": [
            { "type": ["string", "number", "null"] },
            { "type": "object", "properties": properties, "additionalProperties": false }
        ]
    })
}

fn page_schema() -> Value {
    let points = json!({ "type": "number", "description": "Points; 72 are an inch." });
    json!({
        "type": "object",
        "description": "Paper, margins, and columns. Fields left out stay as they are.",
        "properties": {
            "size": { "type": "string", "enum": ["letter", "legal", "tabloid", "a3", "a4", "a5"] },
            "orientation": { "type": "string", "enum": ["portrait", "landscape"] },
            "width": points, "height": points,
            "margin_top": points, "margin_bottom": points, "margin_left": points, "margin_right": points,
            "columns": { "type": "integer", "minimum": 1, "maximum": 12, "description": "Columns of text." },
            "column_gap": points,
            "first_page_number": { "type": "integer" }
        },
        "additionalProperties": false
    })
}

fn band_schema(description: &str) -> Value {
    let text = json!({ "type": "string", "description": "Text. {PAGE} and {NUMPAGES} become page numbers." });
    json!({
        "type": "object",
        "description": description,
        "properties": { "left": text, "center": text, "right": text },
        "additionalProperties": false
    })
}

fn block_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": {
                "type": "string",
                "enum": ["paragraph", "heading", "list", "table", "image", "quote", "code", "callout", "divider", "page_break", "section_break", "table_of_contents"],
                "description": "paragraph: text or runs, style, paragraph_format. heading: text or runs, level. list: items, ordered, start. table: rows, header, widths, column_align, style, caption. image: path, width, height, alt, align, caption. quote: text or runs. code: text. callout (a shaded box for a key point): text or runs, title. divider and page_break: nothing else. section_break: begins, page (the setup of the pages after it). table_of_contents: title, levels."
            },
            "text": { "type": "string", "description": "Plain text." },
            "runs": runs("Text in pieces with their own formatting, instead of text."),
            "level": { "type": "integer", "minimum": 1, "maximum": 9, "description": "heading: 1 is the highest." },
            "style": { "type": "string", "description": "paragraph: a paragraph style. table: a table style. By name." },
            "paragraph_format": paragraph_format(),
            "ordered": { "type": "boolean", "description": "list: numbers instead of bullets." },
            "start": { "type": "integer", "description": "list: first number." },
            "items": {
                "type": "array",
                "description": "list: the items.",
                "items": {
                    "anyOf": [
                        { "type": "string" },
                        {
                            "type": "object",
                            "properties": {
                                "text": { "type": "string" },
                                "runs": more_runs(),
                                "level": { "type": "integer", "minimum": 0, "maximum": 8, "description": "0 is the outermost." }
                            },
                            "additionalProperties": false
                        }
                    ]
                }
            },
            "rows": { "type": "array", "description": "table: rows of cells. Columns of numbers are aligned right by themselves.", "items": { "type": "array", "items": cell(false) } },
            "header": { "type": "boolean", "description": "table: the first row is a heading that repeats on every page. Default: true." },
            "widths": { "type": "array", "items": { "type": "number" }, "description": "table: relative column widths. Fitted to the contents by default." },
            "column_align": { "type": "array", "items": align("One per column."), "description": "table: alignment of each column." },
            "caption": { "type": "string", "description": "table, image: a line of text with it." },
            "path": { "type": "string", "description": "image: path of the picture file (PNG, JPEG, GIF, BMP, TIFF, WebP, or SVG)." },
            "width": { "type": "number", "description": "image: points. Its own size, or the text width if that is smaller, by default." },
            "height": { "type": "number", "description": "image: points. Follows from the width by default." },
            "alt": { "type": "string", "description": "image: what it shows, for people who cannot see it." },
            "align": align("image: position on the line."),
            "title": { "type": "string", "description": "callout, table_of_contents: a heading for it." },
            "begins": { "type": "string", "enum": ["next_page", "continuous", "even_page", "odd_page"], "description": "section_break: where the new section starts. Default: next_page." },
            "page": page_schema(),
            "levels": { "type": "integer", "minimum": 1, "maximum": 9, "description": "table_of_contents: levels of headings to list. Default: 3." }
        },
        "required": ["type"],
        "additionalProperties": false
    })
}

/// One flat object, so that a wrong field gets an error that names it. Every field means the same
/// in each operation that takes it.
fn operation_schema() -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let count =
        |description: &str| json!({ "type": "integer", "minimum": 0, "description": description });
    let on = |description: &str| json!({ "type": "boolean", "description": description });
    let mut properties = Map::new();
    let mut add = |fields: Value| {
        if let Value::Object(fields) = fields {
            properties.extend(fields);
        }
    };
    add(json!({
            "op": {
                "type": "string",
                "enum": [
                    "insert", "delete", "move", "replace", "set_text", "replace_text", "format_text",
                    "format_paragraph", "set_list", "define_style", "set_cells", "insert_rows",
                    "delete_rows", "insert_columns", "delete_columns", "format_table", "format_cells",
                    "merge_cells", "unmerge_cells", "format_image", "delete_image", "page_setup",
                    "set_header", "set_footer", "update_table_of_contents", "add_comment",
                    "reply_comment", "resolve_comment", "delete_comment", "accept_changes",
                    "reject_changes", "add_footnote", "set_properties", "insert_text", "delete_text",
                    "split_block", "join_blocks"
                ],
                "description": "Fields of each (? means optional). insert: blocks or markdown, and one of after, before, at. delete: block, to?. move: block, to?, and after or before. replace: block, to?, blocks or markdown. set_text: block, text or runs. replace_text: find, replace, block?, to?, match_case?, whole_word?, regex?, expect?. format_text: block, to?, find? or start? and end?, text_format. format_paragraph: block, to?, paragraph_format. set_list: block, to?, kind, level?, start?. define_style: name, based_on?, next?, text_format?, paragraph_format?. set_cells: table, cells. insert_rows: table, after_row, rows or count. delete_rows: table, row, count?. insert_columns: table, after_column, columns or count. delete_columns: table, column, count?. format_table: table, style?, widths?, align?, header?, banded?, border?. format_cells: table, row?, column?, row_count?, column_count?, cell_format. merge_cells: table, row, column, row_count, column_count. unmerge_cells: table, row, column. format_image: image, width?, height?, alt?, path?. delete_image: image. page_setup: page, section?. set_header and set_footer: content?, pages?, section?. update_table_of_contents: nothing. add_comment: block, text, find? or start? and end?. reply_comment: comment, text. resolve_comment: comment, resolved?. delete_comment: comment. accept_changes and reject_changes: changes?, author?. add_footnote: block, text, find?. set_properties: title?, author?, subject?, keywords?. insert_text: block, offset, text, text_format?. delete_text: block, start, end. split_block: block, offset. join_blocks: block (with the one after it)."
            },
            "block": text("Id of a paragraph or table, from doc_read."),
            "to": text("Id of the last block, to act on all blocks from 'block' through it."),
            "after": text("Id of the block that the new or moved blocks go after."),
            "before": text("Id of the block that they go before."),
            "at": { "type": "string", "enum": ["start", "end"], "description": "Insert at the start or end of the document." },
            "blocks": { "type": "array", "items": block_schema(), "description": "New content as blocks." },
            "markdown": text("New content as Markdown."),
            "text": text("New text. set_text keeps the formatting of words that stay. In comments and footnotes, their text."),
            "runs": more_runs(),
    }));
    add(json!({
            "find": text("Text to look for."),
            "replace": text("Text to put in its place. With regex, $1 is the first group."),
            "match_case": on("Tell capital and small letters apart."),
            "whole_word": on("Match whole words only."),
            "regex": on("'find' is a regular expression."),
            "expect": count("Fail unless there are this many matches."),
            "start": count("Text: first character, counted from 0. set_list: number to start from."),
            "end": count("Character after the last one."),
            "offset": count("Character position, counted from 0."),
            "text_format": text_format("Text settings. Fields left out stay as they are.", None),
            "paragraph_format": { "type": "object", "description": "Paragraph settings, with the fields of paragraph_format in blocks." },
            "kind": { "type": "string", "enum": ["bullet", "number", "none"] },
            "level": count("List level; 0 is the outermost."),
            "name": text("Name of the style."),
            "based_on": text("Style to start from."),
            "next": text("Style of the paragraph that follows."),
    }));
    add(json!({
            "table": text("Id of a table, from doc_read."),
            "cells": {
                "type": "array",
                "description": "Cells to fill.",
                "items": {
                    "type": "object",
                    "properties": {
                        "row": { "type": "integer", "minimum": 1 },
                        "column": { "type": "integer", "minimum": 1 },
                        "text": { "type": "string" },
                        "runs": more_runs()
                    },
                    "required": ["row", "column"],
                    "additionalProperties": false
                }
            },
            "row": count("Row, counted from 1."),
            "column": count("Column, counted from 1."),
            "row_count": count("How many rows, from 'row'."),
            "column_count": count("How many columns, from 'column'."),
            "count": count("How many. Default: 1."),
            "after_row": count("The new rows go below this one; 0 puts them first."),
            "after_column": count("The new columns go right of this one; 0 puts them first."),
            "rows": { "type": "array", "items": { "type": "array", "items": cell(true) }, "description": "New rows of cells." },
            "columns": { "type": "array", "items": { "type": "array", "items": cell(true) }, "description": "New columns, each a list of cells from top to bottom." },
            "cell_format": { "type": "object", "properties": cell_look(), "additionalProperties": false },
            "style": text("Table style by name."),
            "widths": { "type": "array", "items": { "type": "number" }, "description": "Relative column widths." },
            "align": align("Position of the table on the page."),
            "header": on("The first row repeats on every page."),
            "banded": on("Shade every other row, if the style does."),
            "border": border("All sides and inside lines when left out."),
    }));
    add(json!({
            "image": text("Id of a picture, such as 1A2B3C4D#1, from doc_read."),
            "width": { "type": "number", "description": "Points. The other side follows unless it is given too." },
            "height": { "type": "number", "description": "Points." },
            "alt": text("What the picture shows."),
            "path": text("A picture file to put in its place."),
            "section": { "type": "integer", "minimum": 1, "description": "Section, counted from 1. All by default." },
            "page": { "type": "object", "description": "Page settings, with the fields of page in blocks." },
            "pages": { "type": "string", "enum": ["default", "first", "even"], "description": "Which pages the header or footer is for." },
            "content": band_schema("Text of the header or footer. Leave it out to remove it."),
            "comment": text("Id of a comment, from doc_read with comments."),
            "resolved": on("false opens it again. Default: true."),
            "changes": { "type": "array", "items": { "type": "string" }, "description": "Ids from doc_read with changes. All by default." },
            "author": text("accept_changes, reject_changes: only this person's. set_properties: the document's author."),
            "title": text("The document's title."),
            "subject": text("The document's subject."),
            "keywords": text("The document's keywords.")
    }));
    json!({
        "type": "object",
        "properties": properties,
        "required": ["op"],
        "additionalProperties": false
    })
}
