//! Builds a new deck from an outline.

use serde_json::{Map, Value, json};

use super::deck::{Deck, Placeholder};
use super::edit::{Args, Editor, Files, element_of, shape_paths};
use super::themes::{DESIGNS, blank};

const MAX_SLIDES: usize = 1_000;

/// The themes' names and looks, for tool descriptions.
pub const THEMES: [(&str, &str); DESIGNS.len()] = {
    let mut out = [("", ""); DESIGNS.len()];
    let mut i = 0;
    while i < out.len() {
        out[i] = (DESIGNS[i].name, DESIGNS[i].about);
        i += 1;
    }
    out
};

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

/// Where something goes on a new slide.
#[derive(Clone, Copy)]
enum Place {
    Title,
    Index(&'static str),
}

struct Builder<'a, 'b> {
    editor: Editor<'b>,
    part: String,
    slide: String,
    args: &'a Args<'a>,
}

impl Builder<'_, '_> {
    fn run(&mut self, op: &str, fields: Value) -> Result<Value, String> {
        let mut map = fields.as_object().cloned().unwrap_or_default();
        map.entry("slide")
            .or_insert_with(|| self.slide.as_str().into());
        self.editor.apply(op, &map)
    }

    fn start(&mut self, layout: &str) -> Result<(), String> {
        let done = self
            .editor
            .apply("add_slide", &fields(json!({ "layout": layout })))?;
        self.slide = done["slide"].as_str().unwrap_or_default().to_owned();
        self.part = self
            .editor
            .deck
            .slides()?
            .into_iter()
            .find(|s| s.id == self.slide)
            .map(|s| s.part)
            .ok_or("The slide was not added.")?;
        Ok(())
    }

    fn shape(&self, place: Place) -> Result<String, String> {
        let doc = self.editor.deck.package.xml(&self.part)?;
        shape_paths(&doc)
            .into_iter()
            .find(|(_, path)| {
                let own = element_of(&doc, path).and_then(Placeholder::of);
                own.is_some_and(|own| match place {
                    Place::Title => own.is_title(),
                    Place::Index(index) => own.index == index && !own.is_title(),
                })
            })
            .map(|(id, _)| id)
            .ok_or_else(|| "The layout has no place for this.".into())
    }

    /// Fills a placeholder with text, or with a table, chart, or picture.
    fn fill(&mut self, place: Place, value: Option<&Value>) -> Result<(), String> {
        let Some(value) = value else { return Ok(()) };
        let shape = self.shape(place)?;
        let Some(object) = value.as_object() else {
            self.run("set_text", json!({ "shape": shape, "text": prose(value) }))?;
            return Ok(());
        };
        let args = Args::new(object);
        if let Some(chart) = args.get("chart") {
            let mut map = with(chart, "chart", "series")?;
            map.insert("placeholder".into(), shape.into());
            self.run("add_chart", map.into())?;
        } else if let Some(table) = args.get("table") {
            let mut map = with(table, "table", "rows")?;
            map.insert("placeholder".into(), shape.into());
            map.entry("style").or_insert_with(|| "minimal".into());
            map.entry("vertical_align")
                .or_insert_with(|| "middle".into());
            let rows = map["rows"].as_array().map_or(0, Vec::len);
            // Few rows can be read from further away.
            map.entry("size")
                .or_insert_with(|| if rows <= 8 { 16 } else { 14 }.into());
            self.run("add_table", map.into())?;
        } else if let Some(path) = args.text("picture")? {
            self.run(
                "add_picture",
                json!({
                    "placeholder": shape,
                    "path": path,
                    "fit": args.text("fit")?.unwrap_or("contain"),
                    "alt_text": args.text("alt_text")?.unwrap_or_default(),
                }),
            )?;
        } else {
            let text = args
                .get("body")
                .ok_or("Give text, or an object with 'body', 'table', 'chart', or 'picture'.")?;
            self.run("set_text", json!({ "shape": shape, "text": prose(text) }))?;
        }
        args.finish()
    }

    fn title(&mut self) -> Result<(), String> {
        self.fill(Place::Title, self.args.get("title"))
    }

    fn build(&mut self) -> Result<(), String> {
        let args = self.args;
        let layout = args.choice("layout", &LAYOUTS)?.unwrap_or("content");
        match layout {
            "title" => {
                self.start("Title Slide")?;
                self.title()?;
                self.fill(Place::Index("1"), args.get("subtitle"))?;
            }
            "section" | "closing" => {
                self.start(if layout == "section" {
                    "Section Header"
                } else {
                    "Closing"
                })?;
                self.title()?;
                self.fill(Place::Index("1"), args.get("body"))?;
            }
            "content" => {
                self.start("Title and Content")?;
                self.title()?;
                self.fill(Place::Index("1"), args.get("body"))?;
            }
            "two_columns" => {
                let columns = [args.need("left")?, args.need("right")?];
                let headed = columns.iter().any(|c| c.get("heading").is_some());
                self.start(if headed { "Comparison" } else { "Two Content" })?;
                self.title()?;
                let places = if headed {
                    [("1", "2"), ("3", "4")]
                } else {
                    [("", "1"), ("", "2")]
                };
                for (column, (heading, body)) in columns.into_iter().zip(places) {
                    self.column(column, heading, body)?;
                }
            }
            "three_columns" => {
                let columns = args
                    .list("columns")?
                    .filter(|c| (1..=3).contains(&c.len()))
                    .ok_or(
                        "'columns' must be a list of up to 3 objects with 'heading' and 'body'.",
                    )?;
                self.start("Three Columns")?;
                self.title()?;
                for (column, (heading, body)) in
                    columns
                        .iter()
                        .zip([("10", "11"), ("12", "13"), ("14", "15")])
                {
                    self.column(column, heading, body)?;
                }
            }
            "picture" => {
                self.start("Picture with Caption")?;
                self.title()?;
                self.fill(Place::Index("1"), args.get("body"))?;
                let picture = args.need_text("picture")?;
                let shape = self.shape(Place::Index("13"))?;
                self.run(
                    "add_picture",
                    json!({
                        "placeholder": shape,
                        "path": picture,
                        "fit": args.text("fit")?.unwrap_or("cover"),
                        "alt_text": args.text("alt_text")?.unwrap_or_default(),
                    }),
                )?;
            }
            "big_number" => match args.list("numbers")? {
                Some(numbers) => self.numbers(numbers)?,
                None => {
                    self.start("Big Number")?;
                    self.title()?;
                    self.fill(Place::Index("10"), Some(args.need("number")?))?;
                    self.fill(Place::Index("11"), args.get("body"))?;
                }
            },
            "quote" => {
                self.start("Quote")?;
                self.fill(Place::Index("10"), Some(args.need("quote")?))?;
                self.fill(Place::Index("11"), args.get("source"))?;
            }
            "table" | "chart" => {
                let value = json!({ layout: args.need(layout)? });
                let body = args.get("body");
                self.start(if body.is_some() {
                    "Content with Notes"
                } else {
                    "Title and Content"
                })?;
                self.title()?;
                self.fill(Place::Index("1"), Some(&value))?;
                self.fill(Place::Index("2"), body)?;
            }
            "title_only" => {
                self.start("Title Only")?;
                self.title()?;
            }
            _ => self.start("Blank")?,
        }
        if let Some(fill) = args.get("background") {
            self.run("set_background", json!({ "fill": fill }))?;
        }
        if let Some(text) = args.get("notes") {
            self.run("set_notes", json!({ "text": text }))?;
        }
        for (i, extra) in args.list("add")?.into_iter().flatten().enumerate() {
            let op = extra["op"]
                .as_str()
                .filter(|op| op.starts_with("add_") && *op != "add_slide")
                .ok_or("'add' takes operations such as add_text_box, add_shape, add_picture, add_line, add_table, and add_chart.")?
                .to_owned();
            self.run(&op, extra.clone())
                .map_err(|e| format!("Item {} of 'add' ({op}): {e}", i + 1))?;
        }
        self.drop_empty()
    }

    fn column(
        &mut self,
        value: &Value,
        heading: &'static str,
        body: &'static str,
    ) -> Result<(), String> {
        let Some(object) = value.as_object() else {
            return self.fill(Place::Index(body), Some(value));
        };
        let mut rest = object.clone();
        if let Some(text) = rest.remove("heading") {
            self.fill(Place::Index(heading), Some(&text))?;
        }
        self.fill(Place::Index(body), Some(&Value::Object(rest)))
    }

    /// Several numbers side by side, each with what it means below.
    fn numbers(&mut self, numbers: &[Value]) -> Result<(), String> {
        if !(1..=4).contains(&numbers.len()) {
            return Err("'numbers' takes 1 to 4 entries.".into());
        }
        self.start("Title Only")?;
        self.title()?;
        let (page_w, page_h) = self.editor.deck.size();
        let (left, gap) = (54.0, 28.0);
        let count = numbers.len() as f32;
        let width = (page_w - left * 2.0 - gap * (count - 1.0)) / count;
        let size = [80.0, 66.0, 54.0, 44.0][numbers.len() - 1];
        for (i, item) in numbers.iter().enumerate() {
            let own = Args::of(item, "Each entry of 'numbers'")?;
            let number = match own.need("number")? {
                Value::Number(n) => n.to_string(),
                Value::String(text) => text.clone(),
                _ => return Err("'number' must be text such as \"42%\".".into()),
            };
            let label = own.need("label")?;
            let x = left + (width + gap) * i as f32;
            let middle = page_h * 0.52;
            self.run(
                "add_text_box",
                json!({
                    "x": x, "y": middle - size * 1.4, "width": width, "height": size * 1.4,
                    "text": number, "size": size, "bold": true, "font": "heading",
                    "color": "accent1", "vertical_align": "bottom", "autofit": "shrink_text",
                    "wrap": true, "name": format!("Number {}", i + 1),
                }),
            )?;
            self.run(
                "add_text_box",
                json!({
                    "x": x, "y": middle + 4.0, "width": width, "height": 90,
                    "text": label, "size": 18, "autofit": "shrink_text",
                    "name": format!("Label {}", i + 1),
                }),
            )?;
            own.finish()?;
        }
        Ok(())
    }

    /// Placeholders nothing was put in would show as gaps while editing.
    fn drop_empty(&mut self) -> Result<(), String> {
        for shape in self.editor.boxes(&self.part)? {
            if shape.placeholder.is_some()
                && shape.kind != "picture"
                && shape.text.as_ref().is_some_and(|t| t.is_empty)
            {
                self.editor.remove_shape(&self.part, &shape.id)?;
            }
        }
        Ok(())
    }
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// An object as it is, or a list as the object's main field.
fn with(value: &Value, what: &str, main: &str) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map.clone()),
        Value::Array(_) => Ok(fields(json!({ main: value }))),
        _ => Err(format!("'{what}' must be an object with '{main}'.")),
    }
}

/// A plain string is prose and gets no bullets. A list gets the layout's bullets.
fn prose(value: &Value) -> Value {
    match value {
        Value::String(text) => text
            .split('\n')
            .map(|line| json!({ "text": line, "bullet": false }))
            .collect(),
        Value::Number(n) => n.to_string().into(),
        other => other.clone(),
    }
}

/// Builds a deck. The answer lists the slides with their ids.
pub fn create(spec: &Map<String, Value>, files: &Files) -> Result<(Deck, Vec<Value>), String> {
    let args = Args::new(spec);
    let names: Vec<&str> = THEMES.iter().map(|t| t.0).collect();
    let theme = args.choice("theme", &names)?.unwrap_or(names[0]);
    let design = DESIGNS
        .iter()
        .find(|d| d.name == theme)
        .unwrap_or(&DESIGNS[0]);
    let slides = args
        .list("slides")?
        .filter(|s| !s.is_empty())
        .ok_or("'slides' must be a list with at least one slide.")?;
    if slides.len() > MAX_SLIDES {
        return Err(format!("A new deck can have at most {MAX_SLIDES} slides."));
    }
    let title = args
        .text("title")?
        .or_else(|| slides[0]["title"].as_str())
        .unwrap_or_default();
    let mut editor = Editor::new(blank(design, title)?, files);
    if let Some(size) = args.get("size")
        && size.as_str() != Some("16:9")
    {
        editor.apply("set_slide_size", &fields(json!({ "size": size })))?;
    }
    if let Some(colors) = args.get("colors") {
        editor.apply("set_theme_colors", &fields(json!({ "colors": colors })))?;
    }
    if let Some(fonts) = args.get("fonts") {
        let fonts = fonts
            .as_object()
            .ok_or("'fonts' must be an object with 'heading' and 'body'.")?;
        editor.apply("set_theme_fonts", fonts)?;
    }
    let numbers = args.flag("slide_numbers")?.unwrap_or(slides.len() > 1);
    let footer = args.text("footer")?;
    args.finish()?;

    let mut out = Vec::new();
    for (index, slide) in slides.iter().enumerate() {
        let own = Args::of(slide, "Each slide")?;
        let layout = own.text("layout")?.unwrap_or("content").to_owned();
        let place = |e: String| format!("Slide {} ({layout}): {e}", index + 1);
        let mut builder = Builder {
            editor,
            part: String::new(),
            slide: String::new(),
            args: &own,
        };
        builder.build().map_err(place)?;
        editor = builder.editor;
        let slide = builder.slide;
        own.finish().map_err(place)?;
        out.push(json!({ "slide": slide, "position": index + 1, "layout": layout }));
    }
    if numbers || footer.is_some() {
        let mut fields = fields(json!({ "all": true, "slide_numbers": numbers }));
        if let Some(footer) = footer {
            fields.insert("footer".into(), footer.into());
        }
        editor.apply("set_footer", &fields)?;
    }
    editor.fit_text();
    Ok((editor.deck, out))
}
