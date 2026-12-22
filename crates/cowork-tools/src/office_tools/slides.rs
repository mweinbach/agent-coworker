//! `slides_read`, `slides_edit`, `slides_create`, and `slides_render`.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_office::slides::{self, Class, Files, ReadOptions, Slides};
use serde_json::{Map, Value, json};

use super::{
    MAX_OFFICE_BYTES, MAX_RENDERED_PAGES, Target, create_file, file_json, file_text,
    rendered_pages, required_str, with_file, write_file,
};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy, ToolOutput, ToolResult,
};

/// Slides described in full by one read.
const MAX_READ_SLIDES: usize = 10;
/// Slides listed by one outline.
const MAX_OUTLINE_SLIDES: usize = 100;
/// Characters returned by one read.
const MAX_READ_CHARS: usize = 60_000;
const MAX_ISSUES: usize = 40;
const MAX_NAMED_BYTES: usize = 200 * 1024 * 1024;
const DEFAULT_DPI: f32 = 96.0;
const OLD_FORMAT: &str = "This file has the old PowerPoint 97-2003 format. slides_edit writes the result as a new .pptx file, so pass 'output', and the old file stays as it is.";
const OLD_MACROS: &str = "This file has macros. A new file that ends in .pptm, .ppsm, or .potm keeps them, and one that ends in .pptx, .ppsx, or .potx leaves them out.";

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    vec![
        Arc::new(SlidesReadTool),
        Arc::new(SlidesEditTool),
        Arc::new(SlidesCreateTool),
        Arc::new(SlidesRenderTool),
    ]
}

fn file_field() -> Value {
    json!({ "type": "string", "description": "Path to the PowerPoint file (.pptx, .pptm, .ppsx, .potx, .ppt, .pps, or .pot)." })
}

/// Reads a choice of slides such as `2-4,s258,last`: positions from 1, or slide ids.
fn choose(slides: &Slides, choice: &str) -> Result<Vec<usize>, String> {
    let total = slides.len();
    if choice.trim() == "all" {
        return Ok((0..total).collect());
    }
    let one = |word: &str| -> Result<usize, String> {
        let word = word.trim();
        let found = match word {
            "last" => total.checked_sub(1),
            _ => match word.parse::<usize>() {
                Ok(n) => n.checked_sub(1).filter(|i| *i < total),
                Err(_) => (0..total).find(|i| slides.id(*i) == word),
            },
        };
        found.ok_or_else(|| {
            format!(
                "There is no slide '{word}'. The deck has {total} slides. Use positions such as '2-4,7' or slide ids from slides_read."
            )
        })
    };
    let mut out = Vec::new();
    for item in choice.split(',').filter(|i| !i.trim().is_empty()) {
        let (from, to) = match item.split_once('-') {
            Some((from, to)) => (one(from)?, one(to)?),
            None => {
                let at = one(item)?;
                (at, at)
            }
        };
        if from > to {
            return Err(format!("'{}' runs backward.", item.trim()));
        }
        for index in from..=to {
            if !out.contains(&index) {
                out.push(index);
            }
        }
    }
    if out.is_empty() {
        return Err("'slides' names no slide. Use positions such as '2-4,7'.".into());
    }
    Ok(out)
}

/// Positions as ranges, for telling the model what to ask for next.
fn ranges(slides: &[usize]) -> String {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for index in slides {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == *index => *end = *index,
            _ => out.push((*index, *index)),
        }
    }
    out.iter()
        .map(|(from, to)| {
            if from == to {
                (from + 1).to_string()
            } else {
                format!("{}-{}", from + 1, to + 1)
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn put_issues(out: &mut Value, mut issues: Vec<Value>) {
    let found = issues.len();
    issues.truncate(MAX_ISSUES);
    out["issues"] = issues.into();
    if found > MAX_ISSUES {
        out["issues_note"] =
            format!("{found} problems were found. The first {MAX_ISSUES} are listed.").into();
    }
}

fn read_deck(bytes: &[u8], args: &Map<String, Value>) -> Result<Value, String> {
    let slides = Slides::open(bytes)?;
    let mut out = read_slides(&slides, args)?;
    if slides::is_old(bytes) {
        out["old_format"] = OLD_FORMAT.into();
        out["left_out"] = slides.left_out().into();
        if slides.deck().has_macros() {
            out["macros"] = OLD_MACROS.into();
        }
    }
    Ok(out)
}

fn read_slides(slides: &Slides, args: &Map<String, Value>) -> Result<Value, String> {
    let choice = args.get("slides").and_then(Value::as_str);
    let deck = slides.deck();
    if args.get("check").and_then(Value::as_bool) == Some(true) {
        let chosen = choose(slides, choice.unwrap_or("all"))?;
        let mut out = json!({ "slide_count": slides.len(), "checked": ranges(&chosen) });
        put_issues(&mut out, deck.issues(Some(&chosen))?);
        return Ok(out);
    }
    let Some(choice) = choice else {
        let from = args
            .get("from")
            .and_then(Value::as_u64)
            .map_or(0, |n| (n as usize).saturating_sub(1));
        let mut out = deck.outline(from, MAX_OUTLINE_SLIDES)?;
        let end = from + MAX_OUTLINE_SLIDES;
        if end < slides.len() {
            out["note"] = format!(
                "Slides {} to {end} of {} are listed. Pass from: {} for the next ones.",
                from + 1,
                slides.len(),
                end + 1
            )
            .into();
        }
        return Ok(out);
    };
    let options = ReadOptions {
        formatting: args.get("formatting").and_then(Value::as_bool) == Some(true),
    };
    let chosen = choose(slides, choice)?;
    let mut list = Vec::new();
    let mut length = 0;
    for index in chosen.iter().take(MAX_READ_SLIDES) {
        let slide = deck.read_slide(*index, options)?;
        length += slide.to_string().len();
        if length > MAX_READ_CHARS && !list.is_empty() {
            break;
        }
        list.push(slide);
    }
    let rest = &chosen[list.len()..];
    let mut out = json!({ "slide_count": slides.len(), "slides": list });
    if !rest.is_empty() {
        out["note"] = format!(
            "This answer stops before slides {}. Ask for them in another call.",
            ranges(rest)
        )
        .into();
    }
    Ok(out)
}

/// Reads the pictures, media, and decks that `value` names, with the same checks as any other
/// file.
async fn named_files(ctx: &ToolExecutionContext, value: &Value) -> ToolResult<Files> {
    let mut files = Files::new();
    let mut total = 0;
    for path in slides::file_paths(value) {
        let bytes = with_file(ctx, &path, |bytes, _| Ok(bytes)).await?;
        total += bytes.len();
        if total > MAX_NAMED_BYTES {
            return Err(ToolError::Execution(
                "The files to add are larger than 200 MiB together. Use smaller ones, add them in several calls, or link to a video with 'link'."
                    .into(),
            ));
        }
        files.insert(path, bytes);
    }
    Ok(files)
}

struct SlidesReadTool;

#[async_trait]
impl BuiltinTool for SlidesReadTool {
    fn name(&self) -> &str {
        "slides_read"
    }

    fn description(&self) -> &str {
        "Read a PowerPoint presentation (.pptx slide deck): the outline with slide ids, titles, layouts, and theme, or chosen slides with every shape's id, position, text, table, chart data, animations, transition, video and sound, and speaker notes. Also checks slides for text that overflows, overlaps, or is hard to read. Start here before slides_edit."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": file_field(),
                "slides": { "type": "string", "description": "Slides to describe in full: positions from 1 or slide ids, such as '2-4,7', 's258', 'last', or 'all'. At most 10 per call. Leave out for the outline." },
                "from": { "type": "integer", "minimum": 1, "description": "First slide of the outline, for decks with more than 100 slides." },
                "formatting": { "type": "boolean", "description": "Also list the font, size, color, and links of each piece of text. Only with 'slides'." },
                "check": { "type": "boolean", "description": "Only list layout problems (text_overflow, off_slide, overlap, low_contrast, small_text, empty_placeholder) on the given slides, or on all of them." }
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
        let answer = with_file(ctx, &file, move |bytes, _| read_deck(&bytes, &args)).await?;
        Ok(file_json(&answer))
    }
}

/// What each operation does and the fields it takes. `?` marks a field that can be left out.
const OPERATIONS: [(&str, &str); 48] = [
    (
        "add_slide",
        "layout (a name from the outline), title?, body?, notes?, position?, ref?. Answers with the ids of the new slide's placeholders",
    ),
    ("duplicate_slide", "slide, position?, ref?"),
    (
        "copy_slides",
        "slide, slides, or all, from_file? (another deck, whose ids they are), position?, ref? (for one slide). Copies take on this deck's theme and layouts",
    ),
    ("delete_slide", "slide or slides"),
    ("move_slide", "slide, position"),
    ("set_layout", "slide, layout"),
    ("hide_slide", "slide or slides, hidden? (default true)"),
    ("set_notes", "slide, text: speaker notes"),
    (
        "set_background",
        "fill ('none' goes back to the theme's), slide or slides?. Without slides it changes the slide master",
    ),
    (
        "set_transition",
        "slide, slides, or all, type?, direction?, duration? or speed?, advance_after_seconds?, advance_by_itself? (false: stop doing so), advance_on_click?, sound? (a WAV file, 'stop_previous', or 'none'), loop_sound?. What is left out stays, also when only the type changes",
    ),
    (
        "add_animation",
        "shape, effect, kind? (default: what the effect is for), direction?, start?, delay?, duration?, repeat?, by_paragraph?, trigger?, bookmark?, position?, ref?, text_by? (word or letter), text_delay? (percent), bounce_end? (seconds), color? (needed for fill_color, line_color, font_color, object_color, and color_pulse), size? (grow_shrink, percent), degrees? (spin), transparency? (percent), path? (custom_path), sound? (as in set_transition)",
    ),
    (
        "change_animation",
        "slide, animation, and any field of add_animation but shape and position. trigger 'none' puts it back in the slide's own order",
    ),
    ("move_animation", "slide, animation, position"),
    (
        "remove_animation",
        "slide, animation, or shape for all of its animations, or all for the whole slide",
    ),
    (
        "set_footer",
        "slide_numbers?, footer?, date?, slide or slides?. Empty text removes one",
    ),
    (
        "set_text",
        "shape, text, text formatting?, box settings?: replaces all text and keeps the look",
    ),
    (
        "format_text",
        "shape, text formatting or box settings, paragraphs? (numbers from 1), find? (only these words)",
    ),
    (
        "replace_text",
        "find, replace, match_case?, notes? (also in speaker notes), slide or slides?",
    ),
    (
        "add_text_box",
        "slide, x, y, width, text, height?, fill?, line?, text formatting?, box settings?, name?, ref?",
    ),
    (
        "add_shape",
        "slide, x, y, width, height, geometry?, text?, fill?, line?, shadow?, corner_radius?, text formatting?, box settings?, name?, alt_text?, ref?",
    ),
    (
        "add_line",
        "slide, x1, y1, x2, y2, or from_shape and to_shape to connect shapes, style?, color?, thickness?, dash?, start_arrow?, end_arrow?, ref?",
    ),
    (
        "add_picture",
        "slide, path, x?, y?, width?, height?, or placeholder, fit?, alt_text?, ref?",
    ),
    ("replace_picture", "shape, path: keeps position and size"),
    (
        "add_media",
        "slide, path (a video or sound file to put in the deck) or link (to leave it outside, for large files), x?, y?, width?, height?, poster?, length?, start?, volume?, muted?, loop?, hide_when_stopped?, full_screen?, rewind?, across_slides?, trim_start?, trim_end?, fade_in?, fade_out?, bookmarks?, captions?, captions_label?, captions_language?, ref?",
    ),
    (
        "set_media",
        "shape, and any field of add_media from poster on, but length",
    ),
    (
        "add_table",
        "slide, rows, x?, y?, width?, height?, or placeholder, style?, header_row?, banded_rows?, total_row?, first_column?, last_column?, column_widths?, text formatting?, border?, ref?",
    ),
    (
        "set_table_cells",
        "shape, cells, or values with row? and column? as the first cell, style?, column_widths?, row_heights?, header_row?, banded_rows?, total_row?, first_column?, last_column?",
    ),
    (
        "insert_table_rows",
        "shape, position? (default: at the end), count?, values?",
    ),
    ("delete_table_rows", "shape, position, count?"),
    (
        "insert_table_columns",
        "shape, position?, count?, values? (one list per column)",
    ),
    ("delete_table_columns", "shape, position, count?"),
    (
        "merge_table_cells",
        "shape, row, column, rows, columns. 1 by 1 splits a merged cell",
    ),
    (
        "add_chart",
        "slide, type, categories, series, x, y, width, height, or placeholder, stacked?, title?, legend?, data_labels?, number_format?, x_title?, y_title?, alt_text?, ref?",
    ),
    (
        "set_chart_data",
        "shape, categories?, series?, title?, legend?, data_labels?, number_format?",
    ),
    (
        "set_position",
        "shape, x?, y?, width?, height?, rotation?, flip_horizontal?, flip_vertical?",
    ),
    (
        "format_shape",
        "shape, fill?, line?, shadow?, geometry?, corner_radius?, box settings?",
    ),
    (
        "order_shape",
        "shape or shapes, to (front, back, forward, backward)",
    ),
    ("duplicate_shape", "shape, x?, y?, ref?"),
    (
        "copy_shapes",
        "slide, shape or shapes, to_slide? (required with from_file), from_file? (another deck, whose slide and shapes they are), x?, y? (top left of all copies together), ref? (for one shape)",
    ),
    ("delete_shape", "shape or shapes"),
    (
        "align_shapes",
        "shapes, to (left, center, right, top, middle, bottom), relative_to? (selection or slide)",
    ),
    (
        "distribute_shapes",
        "shapes, direction, relative_to? (default: selection, whose outer shapes stay)",
    ),
    ("group_shapes", "shapes, name?, ref?"),
    (
        "ungroup_shapes",
        "shape or shapes. Answers with the shapes that were inside",
    ),
    ("set_alt_text", "shape, text?, name?"),
    (
        "set_slide_size",
        "size, or width and height, scale_content? (default true)",
    ),
    ("set_theme_colors", "colors, name?"),
    ("set_theme_fonts", "heading?, body?"),
];

const COLOR: &str = "#RRGGBB, a theme color (text1, text2, background1, background2, accent1 to accent6), or a shade such as 'accent1 lighter 40%' or 'accent2 darker 25%'. Prefer theme colors.";

/// Character formatting.
fn run_fields() -> Map<String, Value> {
    fields(json!({
        "bold": { "type": "boolean" },
        "italic": { "type": "boolean" },
        "underline": { "type": "boolean" },
        "strike": { "type": "boolean" },
        "size": { "type": ["number", "string"], "description": "Text size in points. In set_slide_size: '16:9', '16:10', or '4:3'. In animations: percent." },
        "color": { "type": "string", "description": COLOR },
        "highlight": { "type": "string", "description": "A color behind the text, or 'none'." },
        "font": { "type": "string", "description": "'heading' or 'body' for the theme's fonts, or a font name." },
        "script": { "type": "string", "enum": ["super", "sub", "normal"] },
        "link": { "type": "string", "description": "https://, mailto:, or slide:3 for a slide. 'none' removes a link. In add_media: a video or sound file's path as seen from the deck's folder." }
    }))
}

/// Paragraph formatting.
fn paragraph_fields() -> Map<String, Value> {
    fields(json!({
        "align": { "type": "string", "enum": ["left", "center", "right", "justify"] },
        "level": { "type": "integer", "minimum": 1, "maximum": 9, "description": "Outline level. 1 is the top." },
        "bullet": { "type": ["boolean", "string"], "description": "true, false, 'number', 'letter', 'roman', or a character." },
        "line_spacing": { "type": "number", "description": "In lines, such as 1.2." },
        "space_before": { "type": "number", "description": "In points." },
        "space_after": { "type": "number", "description": "In points." }
    }))
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn object(properties: Map<String, Value>, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// Text as a string or as paragraphs.
fn text_field(description: &str) -> Value {
    let mut run = run_fields();
    run["size"] = json!({ "type": "number" });
    run.insert("text".into(), json!({ "type": "string" }));
    let mut paragraph = run.clone();
    paragraph.extend(paragraph_fields());
    paragraph.insert(
        "runs".into(),
        json!({ "type": "array", "items": object(run, &["text"]), "description": "Instead of text, for mixed formatting in one paragraph." }),
    );
    json!({
        "description": format!("{description} A string (each line is a paragraph), or a list of strings and paragraph objects."),
        "type": ["string", "array"],
        "items": { "anyOf": [{ "type": "string" }, object(paragraph, &[])] }
    })
}

fn fill_field() -> Value {
    json!({
        "type": ["string", "object"],
        "description": "A color, 'none', or an object: {color, transparency}, {colors: [two or more], angle} for a gradient, or {picture: path}.",
        "properties": {
            "color": { "type": "string" },
            "colors": { "type": "array", "items": { "type": "string" } },
            "angle": { "type": "number", "description": "Degrees. 0 runs left to right, 90 top to bottom." },
            "transparency": { "type": "number", "minimum": 0, "maximum": 100 },
            "picture": { "type": "string", "description": "Path to a picture." }
        },
        "additionalProperties": false
    })
}

fn line_field(description: &str) -> Value {
    json!({
        "type": ["string", "object"],
        "description": format!("{description} A color, 'none', or an object."),
        "properties": {
            "color": { "type": "string" },
            "thickness": { "type": "number", "description": "In points." },
            "dash": { "type": "string", "enum": ["solid", "dash", "dot", "dash_dot"] },
            "start_arrow": { "type": "string", "enum": ENDS },
            "end_arrow": { "type": "string", "enum": ENDS }
        },
        "additionalProperties": false
    })
}

const ENDS: [&str; 6] = ["none", "triangle", "arrow", "stealth", "diamond", "oval"];
const LEGENDS: [&str; 5] = ["none", "top", "bottom", "left", "right"];
const CHARTS: [&str; 7] = [
    "column", "bar", "line", "area", "pie", "doughnut", "scatter",
];

fn series_field() -> Value {
    json!({
        "type": "array",
        "description": "Each series has 'values' with one number (or null for a gap) per category. Pie and doughnut charts show one series. Scatter charts also need 'x'.",
        "items": object(fields(json!({
            "name": { "type": "string" },
            "values": { "type": "array", "items": { "type": ["number", "null"] } },
            "x": { "type": "array", "items": { "type": ["number", "null"] } },
            "color": { "type": "string" }
        })), &["values"])
    })
}

fn cell_schema(placed: bool) -> Value {
    let mut cell = run_fields();
    cell["size"] = json!({ "type": "number" });
    cell.extend(paragraph_fields());
    cell.extend(fields(json!({
        "text": { "type": ["string", "number", "array"], "description": "As in 'text'." },
        "fill": { "type": ["string", "object"], "description": "As in 'fill'." },
        "border": { "type": ["string", "object"], "description": "As in 'border'." },
        "vertical_align": { "type": "string", "enum": ["top", "middle", "bottom"] }
    })));
    if placed {
        cell.extend(fields(json!({
            "row": { "type": "integer", "minimum": 1 },
            "column": { "type": "integer", "minimum": 1 }
        })));
        return object(cell, &["row", "column"]);
    }
    json!({ "anyOf": [{ "type": ["string", "number", "null"] }, object(cell, &[])] })
}

fn rows_schema(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "items": { "type": "array", "items": cell_schema(false) }
    })
}

/// All fields that operations take.
fn operation_schema() -> Value {
    let id =
        |description: &str| json!({ "type": ["string", "integer"], "description": description });
    let mut all = run_fields();
    all.extend(paragraph_fields());
    all.extend(fields(json!({
        "op": { "type": "string", "enum": slides::OPERATIONS },
        "slide": id("A slide id such as 's258' (best, since positions change), a position from 1, or a 'ref' from this call."),
        "slides": { "type": "array", "items": { "type": ["string", "integer"] }, "description": "Several slides, in place of 'slide'." },
        "all": { "type": "boolean", "description": "Every slide, in place of 'slide'." },
        "shape": id("A shape id from slides_read, together with 'slide', or a 'ref' from this call."),
        "shapes": { "type": "array", "items": { "type": ["string", "integer"] } },
        "ref": { "type": "string", "description": "A name for the new slide or shape that later operations in this call can use as 'slide' or 'shape'." },
        "layout": { "type": "string" },
        "position": { "type": "integer", "minimum": 1, "description": "Counts from 1." },
        "hidden": { "type": "boolean" },
        "name": { "type": "string" },
        "text": text_field("The text."),
        "title": text_field("In add_slide: the title. In charts: a plain string."),
        "body": text_field("In add_slide: text for the main placeholder. In set_theme_fonts: the font for body text."),
        "notes": { "type": ["string", "array", "boolean"], "items": { "type": ["string", "object"] }, "description": "In add_slide: speaker notes. In replace_text: true to include notes." },
        "heading": { "type": "string", "description": "The font for titles." },
        "find": { "type": "string" },
        "replace": { "type": "string" },
        "match_case": { "type": "boolean", "description": "Default true." },
        "paragraphs": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "description": "Only these paragraphs of the shape, counted from 1. Without it all of them change." },
        "x": { "type": "number", "description": "Left edge in points. A 16:9 slide is 960 by 540." },
        "y": { "type": "number", "description": "Top edge in points." },
        "width": { "type": "number" },
        "height": { "type": "number" },
        "rotation": { "type": "number", "description": "Degrees clockwise." },
        "flip_horizontal": { "type": "boolean" },
        "flip_vertical": { "type": "boolean" },
        "geometry": { "type": "string", "description": "rectangle, rounded_rectangle, oval, triangle, diamond, arrow, left_arrow, up_arrow, down_arrow, chevron, pentagon_arrow, hexagon, star, callout, cylinder, cloud, ring, process, decision, terminator, or any PowerPoint preset name." },
        "corner_radius": { "type": "number", "description": "In points, for rounded_rectangle." },
        "fill": fill_field(),
        "line": line_field("The outline."),
        "border": line_field("Cell borders."),
        "shadow": { "type": "boolean" },
        "vertical_align": { "type": "string", "enum": ["top", "middle", "bottom"], "description": "Where text sits in its box." },
        "autofit": { "type": "string", "enum": ["none", "shrink_text", "resize_shape"] },
        "margins": { "type": ["number", "array"], "items": { "type": "number" }, "description": "Space around the text in points: one number, or [left, top, right, bottom]." },
        "columns": { "type": "integer", "minimum": 1, "description": "Text columns. In merge_table_cells: how many columns to merge." },
        "wrap": { "type": "boolean" },
    })));
    all.extend(fields(json!({
        "x1": { "type": "number" }, "y1": { "type": "number" }, "x2": { "type": "number" }, "y2": { "type": "number" },
        "to": { "type": "string", "enum": ["front", "back", "forward", "backward", "left", "center", "right", "top", "middle", "bottom"], "description": "In order_shape: front, back, forward, or backward. In align_shapes: a side or the middle." },
        "relative_to": { "type": "string", "enum": ["selection", "slide"], "description": "Arrange shapes among themselves, or within the slide." },
        "direction": { "type": "string", "description": format!("In distribute_shapes: horizontal or vertical. In animations: {}. In set_transition: {}.", slides::DIRECTIONS, transition_directions()) },
        "from_file": { "type": "string", "description": "Path to another PowerPoint file to copy from. It does not change." },
        "to_slide": id("The slide of the edited deck that the copies go on."),
        "from_shape": id("A shape id or 'ref'."),
        "to_shape": id("A shape id or 'ref'."),
        "style": { "type": "string", "enum": ["straight", "elbow", "curved", "medium", "minimal", "grid", "none"], "description": "Lines: straight, elbow, or curved. Tables: medium, minimal, grid, or none." },
        "thickness": { "type": "number" },
        "dash": { "type": "string", "enum": ["solid", "dash", "dot", "dash_dot"] },
        "start_arrow": { "type": "string", "enum": ENDS },
        "end_arrow": { "type": "string", "enum": ENDS },
        "path": { "type": "string", "description": "Path to a picture (PNG, JPEG, GIF, BMP, TIFF, EMF, or WMF), or in add_media to a video or sound (MP4, MOV, M4V, M4A, MP3, or WAV). For the effect custom_path: a line such as 'M 0 0 L 0.25 0.1', in shares of the slide from where the shape is." },
        "placeholder": id("An empty placeholder's shape id to fill. The new content takes its place."),
        "fit": { "type": "string", "enum": ["contain", "cover", "stretch"], "description": "contain shows the whole picture, cover fills the box and crops." },
        "alt_text": { "type": "string", "description": "What a picture or chart shows, for screen readers." },
        "rows": { "type": ["array", "integer"], "items": { "type": "array", "items": cell_schema(false) }, "description": "In add_table: rows of cells, each text, a number, or an object with 'text' and formatting. In merge_table_cells: how many rows to merge." },
        "cells": { "type": "array", "items": cell_schema(true) },
        "values": rows_schema("Rows of cells. null leaves a cell as it is."),
        "row": { "type": "integer", "minimum": 1 },
        "column": { "type": "integer", "minimum": 1 },
        "count": { "type": "integer", "minimum": 1 },
        "header_row": { "type": "boolean" },
        "banded_rows": { "type": "boolean" },
        "total_row": { "type": "boolean" },
        "first_column": { "type": "boolean" },
        "last_column": { "type": "boolean" },
        "column_widths": { "type": "array", "items": { "type": "number" }, "description": "In points, one per column." },
        "row_heights": { "type": "array", "items": { "type": "number" } },
    })));
    all.extend(fields(json!({
        "type": { "type": "string", "description": format!("Charts: column, bar, line, area, pie, doughnut, or scatter. Transitions: {}.", transition_names()) },
        "stacked": { "type": "string", "enum": ["none", "stacked", "percent"] },
        "categories": { "type": "array", "items": { "type": ["string", "number"] } },
        "series": series_field(),
        "legend": { "type": "string", "enum": LEGENDS },
        "data_labels": { "type": "boolean" },
        "number_format": { "type": "string", "description": "An Excel format such as '0%' or '$#,##0'." },
        "x_title": { "type": "string" },
        "y_title": { "type": "string" },
        "slide_numbers": { "type": "boolean" },
        "footer": { "type": "string" },
        "date": { "type": "string" },
        "speed": { "type": "string", "enum": ["slow", "medium", "fast"] },
        "advance_after_seconds": { "type": "number", "description": "Go on to the next slide by itself." },
        "advance_by_itself": { "type": "boolean" },
        "advance_on_click": { "type": "boolean" },
        "scale_content": { "type": "boolean" },
        "colors": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Theme colors to change, such as {\"accent1\": \"#0F766E\"}. Names: text1, background1, text2, background2, accent1 to accent6, hyperlink, followed_hyperlink." }
    })));
    all.extend(motion_fields());
    object(all, &["op"])
}

/// The fields of animations, video, and sound.
fn motion_fields() -> Map<String, Value> {
    fields(json!({
        "effect": { "type": "string", "enum": effect_names(), "description": effects_by_kind() },
        "kind": { "type": "string", "enum": ["entrance", "emphasis", "exit", "path"], "description": "exit makes an entrance effect take the shape away." },
        "animation": { "type": "integer", "minimum": 1, "description": "Its number in slides_read. Numbers change when others are added, moved, or removed." },
        "start": { "type": "string", "enum": ["on_click", "with_previous", "after_previous", "automatic", "in_sequence"], "description": "Animations: on_click (default), with_previous, or after_previous. Media: on_click (default, a click on it), automatic (when the slide opens), or in_sequence (at the next click anywhere)." },
        "delay": { "type": "number", "minimum": 0, "description": "Seconds." },
        "duration": { "type": "number", "minimum": 0, "description": "Seconds." },
        "repeat": { "type": ["number", "string"], "description": "How many times, 'until_click', or 'until_end' of the slide." },
        "by_paragraph": { "type": "boolean", "description": "One paragraph after another." },
        "text_by": { "type": "string", "enum": ["whole", "word", "letter"], "description": "Text moves as a whole, or one word or letter after the other." },
        "text_delay": { "type": "number", "minimum": 0, "description": "With text_by: how long each word or letter waits for the one before, in percent of the duration." },
        "bounce_end": { "type": "number", "minimum": 0, "description": "For effects that move the shape: how many of the last seconds it swings around its new place." },
        "trigger": { "type": ["string", "integer"], "description": "A shape. The animation plays when that shape is clicked." },
        "degrees": { "type": "number" },
        "transparency": { "type": "number", "minimum": 0, "maximum": 100 },
        "bookmark": { "type": "string", "description": "With 'trigger': the animation plays when this bookmark of that video or sound is reached, instead of at a click." },
        "bookmarks": { "type": "array", "items": { "type": "object" }, "description": "All moments of a video or sound where animations can start, each with name and time in seconds of the whole file. A bookmark where an animation starts has to stay." },
        "captions": { "type": "string", "description": "Path to a WebVTT file with what is said, or 'none' to remove all captions. Each captions_label is one track." },
        "captions_label": { "type": "string", "description": "Such as English." },
        "captions_language": { "type": "string", "description": "Such as en-US." },
        "poster": { "type": "string", "description": "Path to a picture that shows until the video plays." },
        "length": { "type": "number", "description": "How long the file is in seconds, for a linked file." },
        "volume": { "type": "number", "minimum": 0, "maximum": 100 },
        "muted": { "type": "boolean" },
        "loop": { "type": "boolean", "description": "Play again and again until it is stopped." },
        "sound": { "type": "string", "description": "What is heard with a transition or animation: the path of a WAV file, 'stop_previous' to end the one before, or 'none'. One plays at a time, also into the next slides." },
        "loop_sound": { "type": "boolean", "description": "Repeat the sound of the transition until the next one." },
        "hide_when_stopped": { "type": "boolean" },
        "full_screen": { "type": "boolean" },
        "rewind": { "type": "boolean", "description": "Go back to the start after playing." },
        "across_slides": { "type": "boolean", "description": "Go on playing on the slides that follow." },
        "trim_start": { "type": "number", "minimum": 0, "description": "Seconds to leave out at the start." },
        "trim_end": { "type": "number", "minimum": 0, "description": "Seconds to leave out at the end." },
        "fade_in": { "type": "number", "minimum": 0, "description": "Seconds." },
        "fade_out": { "type": "number", "minimum": 0, "description": "Seconds." }
    }))
}

fn effect_names() -> Vec<&'static str> {
    slides::EFFECTS.iter().map(|effect| effect.name).collect()
}

fn effects_by_kind() -> String {
    let of = |class: Class| {
        let own = slides::EFFECTS.iter().filter(|e| e.class == class);
        own.map(|e| e.name).collect::<Vec<_>>().join(", ")
    };
    format!(
        "Entrance (all but bounce also as exit): {}. Emphasis: {}. Path: {}.",
        of(Class::Entrance),
        of(Class::Emphasis),
        of(Class::Path)
    )
}

fn transition_names() -> String {
    let names: Vec<&str> = slides::transitions().map(|own| own.name).collect();
    names.join(", ")
}

fn transition_directions() -> String {
    slides::transitions()
        .filter(|own| !own.directions.is_empty())
        .map(|own| format!("{}: {}", own.name, own.directions.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

fn edit_deck(
    bytes: &[u8],
    name: &str,
    operations: &[Value],
    files: &Files,
) -> Result<(Vec<u8>, Value), String> {
    let (mut deck, left_out) = slides::open_any(bytes)?;
    let changes = deck.edit(operations, files)?;
    if slides::is_old(bytes) {
        deck.fit_file_kind(name)?;
    } else {
        deck.set_file_kind(name)?;
    }
    let touched: Option<BTreeSet<&str>> = changes
        .iter()
        .flat_map(|change| match change["slides"].as_array() {
            // Several slides, each with an entry of its own.
            Some(list) if change["op"] == "copy_slides" => {
                list.iter().map(|new| new["slide"].as_str()).collect()
            }
            _ => vec![change["slide"].as_str()],
        })
        .collect();
    let after = deck.slides()?;
    let checked: Vec<usize> = (0..after.len())
        .filter(|i| {
            touched
                .as_ref()
                .is_none_or(|ids| ids.contains(after[*i].id.as_str()))
        })
        .collect();
    let mut answer = json!({ "slide_count": after.len(), "changes": changes });
    if !left_out.is_empty() {
        answer["left_out"] = left_out.into();
    }
    put_issues(&mut answer, deck.issues(Some(&checked))?);
    let bytes = deck.save()?;
    if bytes.len() as u64 > MAX_OFFICE_BYTES {
        return Err("The deck would be larger than 100 MiB, and could not be opened again here. Link to large videos with 'link' in place of 'path'.".into());
    }
    Ok((bytes, answer))
}

struct SlidesEditTool;

#[async_trait]
impl BuiltinTool for SlidesEditTool {
    fn name(&self) -> &str {
        "slides_edit"
    }

    fn description(&self) -> &str {
        "Edit a PowerPoint presentation (.pptx slide deck) with a list of operations: add, copy (also from another deck), move, or delete slides; change, align, or group shapes; change text, pictures, tables, charts, speaker notes, layouts, backgrounds, footers, and theme colors or fonts; add animations, transitions, video, and sound. Everything else in the file stays as it was. Get slide and shape ids from slides_read first, and look at the result with slides_render."
    }

    fn input_schema(&self) -> Value {
        let list: Vec<String> = OPERATIONS
            .iter()
            .map(|(name, fields)| format!("{name}: {fields}"))
            .collect();
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the PowerPoint file (.pptx, .pptm, .ppsx, .potx, .ppt, .pps, or .pot)." },
                "operations": {
                    "type": "array",
                    "minItems": 1,
                    "items": operation_schema(),
                    "description": format!(
                        "Applied in order. If one fails, nothing is written. Fields per operation ('?' can be left out; operations with 'shape' also need 'slide'):\n{}\nText formatting: bold, italic, underline, strike, size, color, highlight, font, script, link, align, level, bullet, line_spacing, space_before, space_after. Box settings: vertical_align, autofit, margins, columns, wrap.",
                        list.join("\n")
                    )
                },
                "output": { "type": "string", "description": "Path for the edited copy. It must not exist yet. Old files (.ppt, .pps, .pot) need this, with a name that ends in .pptx, .ppsx, or .potx, or in .pptm, .ppsm, or .potm to keep macros." },
                "in_place": { "type": "boolean", "description": "true changes the file itself. Pass this or 'output'." }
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
        let operations = args
            .get("operations")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
            .cloned()
            .ok_or_else(|| {
                ToolError::InvalidArguments("'operations' must list at least one operation.".into())
            })?;
        let files = named_files(ctx, args.get("operations").unwrap_or(&Value::Null)).await?;
        let extension = file.rsplit('.').next().unwrap_or_default();
        let name = match &target {
            Target::New(output) => output.clone(),
            Target::InPlace => {
                if let Some(new) = slides::new_extension(extension) {
                    return Err(ToolError::InvalidArguments(format!(
                        "An old .{extension} file cannot be changed in place. Pass 'output' with a name that ends in .{new}. The old file stays as it is."
                    )));
                }
                file.clone()
            }
        };
        let (path, mut answer) = write_file(ctx, &file, target, move |bytes, _| {
            edit_deck(&bytes, &name, &operations, &files)
        })
        .await?;
        answer["file"] = path.display().to_string().into();
        Ok(file_json(&answer))
    }
}

struct SlidesCreateTool;

const LAYOUTS: [&str; 13] = [
    "title",
    "section",
    "content",
    "two_columns",
    "three_columns",
    "picture",
    "big_number",
    "quote",
    "table",
    "chart",
    "closing",
    "title_only",
    "blank",
];

fn slide_schema() -> Value {
    let column = json!({
        "type": ["string", "array", "object"],
        "description": "Text, a list of points, or an object with an optional 'heading' and one of 'body', 'table', 'chart', or 'picture'.",
        "items": { "type": ["string", "object"] }
    });
    let mut properties = fields(json!({
        "layout": { "type": "string", "enum": LAYOUTS, "description": "Default: content." },
        "title": text_field("The slide's title. State the point, not the topic."),
        "subtitle": text_field("For title slides."),
        "body": text_field("A string is prose; a list becomes bullets. For content, section, closing, picture, big_number, and beside a table or chart."),
        "left": column,
        "right": column,
        "columns": { "type": "array", "minItems": 1, "maxItems": 3, "items": column, "description": "For three_columns." },
        "picture": { "type": "string", "description": "For picture: path to a PNG, JPEG, GIF, BMP, TIFF, EMF, or WMF file." },
        "fit": { "type": "string", "enum": ["contain", "cover", "stretch"] },
        "alt_text": { "type": "string", "description": "What the picture shows." },
        "number": { "type": ["string", "number"], "description": "For big_number: the one number to show." },
        "numbers": {
            "type": "array", "minItems": 1, "maxItems": 4,
            "description": "For big_number: several numbers side by side, instead of 'number'.",
            "items": object(fields(json!({
                "number": { "type": ["string", "number"] },
                "label": { "type": ["string", "array"], "items": { "type": ["string", "object"] } }
            })), &["number", "label"])
        },
        "quote": text_field("For quote."),
        "source": text_field("For quote: who said it."),
        "table": {
            "type": ["array", "object"],
            "description": "For table: rows of cells, the header first, or an object with 'rows' and any add_table field of slides_edit, such as style (medium, minimal, grid, none) or column_widths.",
            "items": { "type": "array", "items": cell_schema(false) }
        },
        "chart": {
            "type": "object",
            "description": "For chart. Other add_chart fields of slides_edit also work.",
            "properties": {
                "type": { "type": "string", "enum": CHARTS },
                "categories": { "type": "array", "items": { "type": ["string", "number"] } },
                "series": series_field(),
                "stacked": { "type": "string", "enum": ["none", "stacked", "percent"] },
                "title": { "type": "string" },
                "legend": { "type": "string", "enum": LEGENDS },
                "data_labels": { "type": "boolean" },
                "number_format": { "type": "string", "description": "An Excel format such as '0%' or '$#,##0'." },
                "x_title": { "type": "string" },
                "y_title": { "type": "string" }
            },
            "required": ["series"]
        }
    }));
    properties.extend(fields(json!({
        "notes": text_field("Speaker notes."),
        "background": fill_field(),
        "add": {
            "type": "array",
            "description": "Extra content: add_text_box, add_shape, add_line, add_picture, add_table, or add_chart operations as in slides_edit, without 'slide'. A 16:9 slide is 960 by 540 points.",
            "items": { "type": "object", "properties": { "op": { "type": "string", "enum": ["add_text_box", "add_shape", "add_line", "add_picture", "add_table", "add_chart"] } }, "required": ["op"] }
        }
    })));
    object(properties, &[])
}

#[async_trait]
impl BuiltinTool for SlidesCreateTool {
    fn name(&self) -> &str {
        "slides_create"
    }

    fn description(&self) -> &str {
        "Create, make, or build a new PowerPoint presentation (.pptx slide deck) from an outline: pick a theme and give each slide a layout with its title, text, picture, table, chart, big number, or quote. Makes real layouts and placeholders that stay editable in PowerPoint. Look at the deck with slides_render afterwards."
    }

    fn input_schema(&self) -> Value {
        let themes: Vec<String> = slides::THEMES
            .iter()
            .map(|(name, look)| format!("{name}: {look}"))
            .collect();
        json!({
            "type": "object",
            "properties": {
                "output": { "type": "string", "description": "Path for the new .pptx file. It must not exist yet." },
                "title": { "type": "string", "description": "The deck's title in its file properties." },
                "theme": { "type": "string", "enum": slides::THEMES.iter().map(|t| t.0).collect::<Vec<_>>(), "description": format!("Default: {}. {}", slides::THEMES[0].0, themes.join(" ")) },
                "colors": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Brand colors in place of the theme's, such as {\"accent1\": \"#0F766E\"}. Names: text1, background1, text2, background2, accent1 to accent6, hyperlink." },
                "fonts": object(fields(json!({ "heading": { "type": "string" }, "body": { "type": "string" } })), &[]),
                "size": { "type": "string", "enum": ["16:9", "16:10", "4:3"], "description": "Default: 16:9." },
                "footer": { "type": "string", "description": "Small text at the bottom of each slide." },
                "slide_numbers": { "type": "boolean", "description": "Default: true for more than one slide." },
                "slides": { "type": "array", "minItems": 1, "maxItems": 1000, "items": slide_schema() }
            },
            "required": ["output", "slides"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        mut args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let output = required_str(&args, "output")?.to_owned();
        args.remove("output");
        let files = named_files(ctx, args.get("slides").unwrap_or(&Value::Null)).await?;
        let name = output.clone();
        let (path, mut answer) = create_file(ctx, &output, move || {
            let (mut deck, made) = slides::create(&args, &files)?;
            deck.set_file_kind(&name)?;
            let mut answer = json!({ "slides": made });
            put_issues(&mut answer, deck.issues(None)?);
            Ok((deck.save()?, answer))
        })
        .await?;
        answer["file"] = path.display().to_string().into();
        Ok(file_json(&answer))
    }
}

struct SlidesRenderTool;

#[async_trait]
impl BuiltinTool for SlidesRenderTool {
    fn name(&self) -> &str {
        "slides_render"
    }

    fn description(&self) -> &str {
        "Render PowerPoint slides (.pptx presentation or deck) as pictures to see how they look: layout, fonts, colors, charts, and images. Also names text that overflows and shapes that overlap. Use it to check a deck after slides_create or slides_edit."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": file_field(),
                "slides": { "type": "string", "description": "Slides to draw: positions from 1 or slide ids, such as '1-4', '2,5', 's258', or 'last'. At most 8 per call. Default: the first 8." },
                "dpi": { "type": "number", "minimum": 36, "maximum": 200, "description": "Default: 96, which draws a 16:9 slide 1280 pixels wide. Use less for an overview, more for small print." }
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
        let dpi = args
            .get("dpi")
            .and_then(Value::as_f64)
            .map_or(DEFAULT_DPI, |dpi| (dpi as f32).clamp(36.0, 200.0));
        let shown = file.clone();
        let own = ctx.clone();
        with_file(ctx, &file, move |bytes, _| {
            let slides = Slides::open(&bytes)?;
            if slides.is_empty() {
                return Ok(file_text(format!("{shown} has no slides.")));
            }
            let mut chosen = match args.get("slides").and_then(Value::as_str) {
                Some(choice) => choose(&slides, choice)?,
                None => (0..slides.len()).collect(),
            };
            let rest = chosen.split_off(chosen.len().min(MAX_RENDERED_PAGES));
            let mut laid_out = slides.layout_slides(&chosen)?;
            for issue in slides.deck().issues(Some(&chosen))?.iter().take(MAX_ISSUES) {
                laid_out.notes.push(format!(
                    "Check slide {}: {}",
                    issue["position"],
                    issue["message"].as_str().unwrap_or_default()
                ));
            }
            if !rest.is_empty() {
                laid_out.notes.push(format!(
                    "Slides {} are not shown. Ask for them in another call.",
                    ranges(&rest)
                ));
            }
            rendered_pages(&own, &shown, &laid_out, dpi, "slides_read")
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fields that an operation's line in the description names.
    fn named_fields(line: &str) -> Vec<&str> {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .collect()
    }

    #[test]
    fn the_description_lists_every_operation_and_only_known_fields() {
        let names: Vec<&str> = OPERATIONS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, slides::OPERATIONS);
        let schema = operation_schema();
        let known = schema["properties"].as_object().unwrap();
        let mut used = BTreeSet::from(["op".to_owned()]);
        for (name, line) in OPERATIONS {
            let line = line
                .replace("text formatting", "")
                .replace("box settings", "");
            let fields: Vec<String> = named_fields(&line).into_iter().map(str::to_owned).collect();
            if !matches!(
                name,
                "set_slide_size" | "set_theme_colors" | "set_theme_fonts"
            ) {
                assert!(fields.iter().any(|f| known.contains_key(f)), "{name}");
            }
            let pieces: Vec<&str> = line.split('?').collect();
            for before in &pieces[..pieces.len() - 1] {
                // Nothing comes before the mark where a group of settings was taken out.
                if let Some(optional) = named_fields(before)
                    .pop()
                    .filter(|_| !before.ends_with(' '))
                {
                    assert!(known.contains_key(optional), "{name}: {optional}");
                }
            }
            used.extend(fields);
        }
        let formatting = [
            run_fields(),
            paragraph_fields(),
            fields(
                json!({ "vertical_align": 0, "autofit": 0, "margins": 0, "columns": 0, "wrap": 0 }),
            ),
        ];
        let unnamed: Vec<&String> = known
            .keys()
            .filter(|key| {
                !used.contains(key.as_str()) && !formatting.iter().any(|f| f.contains_key(*key))
            })
            .collect();
        assert!(unnamed.is_empty(), "no operation names {unnamed:?}");
    }

    const OLD: &[u8] = include_bytes!("../../../cowork-office/tests/fixtures/deck.ppt");

    #[test]
    fn an_old_file_is_read_like_a_new_one_and_edited_into_one() {
        let args = |value: Value| value.as_object().unwrap().clone();
        let read = read_deck(OLD, &args(json!({ "slides": "1" }))).unwrap();
        let shapes = &read["slides"][0]["shapes"];
        assert_eq!(shapes[0]["text"], "Plan", "{read}");
        assert_eq!(read["old_format"], OLD_FORMAT);
        assert!(read["left_out"].is_array(), "{read}");

        let edits =
            [json!({ "op": "set_text", "slide": 1, "shape": shapes[0]["id"], "text": "New plan" })];
        let (bytes, answer) = edit_deck(OLD, "new.ppsx", &edits, &Files::new()).unwrap();
        assert_eq!(answer["slide_count"], read["slide_count"]);
        assert!(!slides::is_old(&bytes));
        let read = read_deck(&bytes, &args(json!({ "slides": "1" }))).unwrap();
        assert_eq!(read["slides"][0]["shapes"][0]["text"], "New plan");
        assert!(read.get("old_format").is_none());

        // The bytes of a new file never get the name of an old one.
        let error = edit_deck(OLD, "new.ppt", &edits, &Files::new()).unwrap_err();
        assert!(error.contains(".pptx"), "{error}");
    }

    #[tokio::test]
    async fn an_old_file_is_never_changed_in_place() {
        let folder = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(folder.path()).unwrap();
        let ctx = ToolExecutionContext::new_for_tests(
            base.clone(),
            base.clone(),
            cowork_config::ProviderName::Openai,
            "gpt-5.4",
        );
        let edit = |target: &str, value: Value| {
            let mut args = json!({
                "file": "Show.PPS",
                "operations": [{ "op": "duplicate_slide", "slide": 1 }],
            });
            args[target] = value;
            args.as_object().unwrap().clone()
        };
        std::fs::write(base.join("Show.PPS"), OLD).unwrap();
        let refused = SlidesEditTool
            .execute(edit("in_place", true.into()), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("ends in .ppsx"), "{refused}");
        SlidesEditTool
            .execute(edit("output", "Show.ppsx".into()), &ctx)
            .await
            .unwrap();
        assert_eq!(std::fs::read(base.join("Show.PPS")).unwrap(), OLD);
        let new = std::fs::read(base.join("Show.ppsx")).unwrap();
        assert_eq!(
            Slides::open(&new).unwrap().len(),
            Slides::open(OLD).unwrap().len() + 1
        );
    }

    #[test]
    fn slides_are_chosen_by_position_or_id() {
        let spec = json!({ "slides": [{ "title": "a" }, { "title": "b" }, { "title": "c" }, { "title": "d" }] });
        let (deck, _) = slides::create(spec.as_object().unwrap(), &Files::new()).unwrap();
        let slides = Slides::of(deck).unwrap();
        assert_eq!(choose(&slides, "all").unwrap(), [0, 1, 2, 3]);
        assert_eq!(choose(&slides, "s258, 1-2,last").unwrap(), [2, 0, 1, 3]);
        for wrong in ["0", "5", "3-2", "x", " , "] {
            assert!(choose(&slides, wrong).is_err(), "{wrong}");
        }
        assert_eq!(ranges(&[0, 1, 2, 5]), "1-3,6");
    }
}
