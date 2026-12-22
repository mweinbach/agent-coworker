//! The cell styles of a workbook. Cells get their looks, so they stay when a style changes later.

use serde_json::{Map, Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{Range, Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{CellFill, Edge, HAlign, LineStyle, NamedStyle, VAlign};
use crate::sheets::styles::{hex, tint, to_hex};

const MAX_STYLES: usize = 1_000;
/// Places that got a style, which are kept so that a macro can ask for it.
const MAX_GIVEN: usize = 2_000;

/// A cell style that a macro made or changed.
#[derive(Debug, Clone)]
pub struct OwnStyle {
    name: String,
    /// With the keys of the "format" operation.
    look: Map<String, Json>,
    is_deleted: bool,
}

/// The cell styles that Excel offers in every workbook.
fn built_in(name: &str) -> Option<Json> {
    const MONEY: &str = r#"_($* #,##0.00_);_($* \(#,##0.00\);_($* "-"??_);_(@_)"#;
    const WHOLE_MONEY: &str = r#"_($* #,##0_);_($* \(#,##0\);_($* "-"_);_(@_)"#;
    Some(match name.to_lowercase().as_str() {
        "normal" => json!({}),
        "percent" => json!({"number_format": "0%"}),
        "currency" => json!({"number_format": MONEY}),
        "currency [0]" => json!({"number_format": WHOLE_MONEY}),
        "comma" => json!({"number_format": MONEY.replace("$* ", "* ")}),
        "comma [0]" => json!({"number_format": WHOLE_MONEY.replace("$* ", "* ")}),
        "good" => json!({"fill": "#C6EFCE", "color": "#006100"}),
        "bad" => json!({"fill": "#FFC7CE", "color": "#9C0006"}),
        "neutral" => json!({"fill": "#FFEB9C", "color": "#9C5700"}),
        "input" => json!({"fill": "#FFCC99", "color": "#3F3F76"}),
        "output" => json!({"fill": "#F2F2F2", "color": "#3F3F3F", "bold": true}),
        "calculation" => json!({"fill": "#F2F2F2", "color": "#FA7D00", "bold": true}),
        "check cell" => json!({"fill": "#A5A5A5", "color": "#FFFFFF", "bold": true}),
        "linked cell" => {
            json!({"color": "#FA7D00", "borders": {"bottom": "double #FF8001"}})
        }
        "note" => json!({"fill": "#FFFFCC"}),
        "warning text" => json!({"color": "#FF0000"}),
        "explanatory text" => json!({"color": "#7F7F7F", "italic": true}),
        "title" => json!({"size": 18, "color": "#44546A"}),
        "heading 1" => {
            json!({"size": 15, "bold": true, "color": "#44546A", "borders": {"bottom": "thick #4472C4"}})
        }
        "heading 2" => {
            json!({"size": 13, "bold": true, "color": "#44546A", "borders": {"bottom": "thick #A2B8E1"}})
        }
        "heading 3" => {
            json!({"bold": true, "color": "#44546A", "borders": {"bottom": "medium #8EA9DB"}})
        }
        "heading 4" => json!({"bold": true, "color": "#44546A"}),
        "total" => {
            json!({"bold": true, "borders": {"top": "thin #4472C4", "bottom": "double #4472C4"}})
        }
        _ => return None,
    })
}

/// The styles with the colors of the theme, such as "Accent1" and "40% - Accent1".
fn accent(name: &str, colors: &[[u8; 3]]) -> Option<Json> {
    let name = name.to_lowercase();
    let (share, own) = match name.split_once("% - ") {
        Some((share, own)) => (share.parse().ok()?, own),
        None => (100, name.as_str()),
    };
    let number: usize = own.strip_prefix("accent")?.parse().ok()?;
    let color = *colors
        .get(3 + number)
        .filter(|_| (1..=6).contains(&number))?;
    let (fill, text) = match share {
        100 => (color, colors[0]),
        20 | 40 | 60 => (tint(color, 1.0 - f64::from(share) / 100.0), colors[1]),
        _ => return None,
    };
    Some(json!({"fill": to_hex(fill), "color": to_hex(text)}))
}

fn line(edge: Edge) -> String {
    let names = LineStyle::NAMES.iter();
    let name = names.into_iter().find(|n| n.1 == edge.style);
    format!("{} {}", name.map_or("thin", |n| n.0), to_hex(edge.color))
}

/// The look of a style of the file, with only the parts that the style decides about.
fn look_of(style: &NamedStyle) -> Json {
    let own = &style.style;
    let mut look = json!({});
    if style.has.number {
        look["number_format"] = (&*own.number_format).into();
    }
    if style.has.font {
        let font = &own.font;
        look["font"] = (&*font.name).into();
        look["size"] = f64::from(font.size).into();
        look["bold"] = font.bold.into();
        look["italic"] = font.italic.into();
        look["underline"] = font.underline.into();
        look["strike"] = font.strike.into();
        look["color"] = font.color.map_or("none".into(), |c| to_hex(c).into());
    }
    if style.has.fill {
        look["fill"] = match &own.fill {
            Some(fill) => fill.color().map_or("none".into(), |c| to_hex(c).into()),
            None => "none".into(),
        };
        if let Some(CellFill::Gradient(angle, stops)) = &own.fill {
            let colors: Vec<String> = stops.iter().map(|s| to_hex(s.1)).collect();
            if let Json::Object(look) = &mut look {
                look.remove("fill");
            }
            look["gradient"] = json!({"angle": angle, "colors": colors});
        }
    }
    if style.has.border {
        let sides = [
            ("left", own.borders.left),
            ("right", own.borders.right),
            ("top", own.borders.top),
            ("bottom", own.borders.bottom),
        ];
        let inside = [
            ("inside_vertical", own.borders.left.or(own.borders.right)),
            ("inside_horizontal", own.borders.top.or(own.borders.bottom)),
        ];
        let lines = sides.into_iter().chain(inside);
        let lines = lines.map(|(side, edge)| (side.to_owned(), edge.map_or("none".into(), line)));
        look["borders"] = Json::Object(lines.map(|(k, v)| (k, v.into())).collect());
    }
    if style.has.alignment {
        look["align"] = match own.align.horizontal {
            HAlign::General => "general",
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
            HAlign::Fill => "fill",
            HAlign::Justify => "justify",
            HAlign::CenterAcross => "center_across",
        }
        .into();
        look["valign"] = match own.align.vertical {
            VAlign::Top => "top",
            VAlign::Center => "center",
            VAlign::Bottom => "bottom",
        }
        .into();
        look["wrap"] = own.align.wrap.into();
    }
    look
}

impl Machine<'_> {
    /// The names of all styles that the workbook has now.
    fn style_names(&self) -> Vec<String> {
        let own = &self.excel.styles;
        let is_known = |name: &str| own.iter().any(|s| s.name.eq_ignore_ascii_case(name));
        let file = self.excel.book.model.named_styles.iter();
        let file = file.map(|s| s.name.clone()).filter(|n| !is_known(n));
        let mut names: Vec<String> = file.collect();
        names.extend(own.iter().filter(|s| !s.is_deleted).map(|s| s.name.clone()));
        names
    }

    fn style_look(&self, name: &str) -> Res<Map<String, Json>> {
        let missing = || {
            Fault::excel(format!(
                "There is no cell style \"{name}\". Add it first with Workbook.Styles.Add."
            ))
        };
        let own = self.excel.styles.iter();
        if let Some(own) = own.into_iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
            return match own.is_deleted {
                true => Err(missing()),
                false => Ok(own.look.clone()),
            };
        }
        let mut file = self.excel.book.model.named_styles.iter();
        let look = match file.find(|s| s.name.eq_ignore_ascii_case(name)) {
            Some(found) => look_of(found),
            None => built_in(name)
                .or_else(|| accent(name, &self.excel.book.model.theme.colors))
                .ok_or_else(missing)?,
        };
        match look {
            Json::Object(look) => Ok(look),
            _ => Err(missing()),
        }
    }

    /// Range.Style: the style that cells have in the file, or that the macro gave them.
    pub(super) fn cell_style_get(&mut self, range: &Range) -> Res {
        let first = range.first()?;
        let given = self.excel.given_styles.iter().rev();
        let mut given = given.filter(|g| g.0 == range.sheet && g.1.covers(first));
        if let Some((_, _, name)) = given.next() {
            return object(Thing::Feature(Feature::Style(name.clone())));
        }
        let own = self.common(range, |s, _| {
            s.cell_style.as_deref().unwrap_or("Normal").into()
        })?;
        match own {
            Value::Text(name) => object(Thing::Feature(Feature::Style(name.to_string()))),
            other => Ok(other),
        }
    }

    pub(super) fn remember_style(&mut self, range: &Range, name: &str) -> Res<()> {
        for area in range.all()? {
            let given = &mut self.excel.given_styles;
            given.retain(|g| g.0 != range.sheet || !area.covers(g.1));
            if given.len() < MAX_GIVEN {
                given.push((range.sheet, area, name.to_owned()));
            }
        }
        Ok(())
    }

    /// Gives cells the look of a style.
    pub(super) fn cell_style_put(&mut self, range: &Range, value: Value) -> Res<()> {
        let name = self.text(&value)?;
        self.style_look(&name)?;
        self.remember_style(range, &name)?;
        if name.eq_ignore_ascii_case("normal") {
            self.clear(range, "formats")?;
            // The usual look is in the cells already, except for what the macro changed in it.
            if !self
                .excel
                .styles
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case("normal"))
            {
                return Ok(());
            }
        }
        let look = self.style_look(&name)?;
        for area in range.all()? {
            self.charge_steps(area.cells().min(200_000) as usize / 8)?;
            self.excel.book.look(range.sheet, area, look.clone())?;
        }
        Ok(())
    }

    pub(super) fn styles_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.style_names().len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let own = match self.plain(index)? {
                    Value::Text(text) => {
                        self.style_look(&text)?;
                        text.to_string()
                    }
                    index => {
                        let at = usize::try_from(to_long(&index)? - 1).ok();
                        let own = at.and_then(|i| self.style_names().into_iter().nth(i));
                        own.ok_or_else(|| Fault::new(9))?
                    }
                };
                object(Thing::Feature(Feature::Style(own)))
            }
            "add" => {
                let [own, based] = args.bind(["name", "basedon"])?;
                let own = self.text(&own)?;
                if own.trim().is_empty() || own.chars().count() > 255 {
                    return Err(Fault::excel("The name of a style has 1 to 255 characters."));
                }
                if self.style_look(&own).is_ok() {
                    return Err(Fault::excel(format!(
                        "There is a cell style \"{own}\" already."
                    )));
                }
                let look = match &based {
                    Value::Object(o) => match o.as_excel() {
                        Some(Thing::Range(range)) => {
                            let first = range.first()?;
                            let sheet = self.excel.book.sheet(range.sheet)?;
                            let style = self
                                .excel
                                .book
                                .model
                                .style(sheet.style_at(first.top, first.left));
                            look_of(&NamedStyle::whole(&own, style.clone()))
                        }
                        _ => return Err(Fault::new(13)),
                    },
                    _ => json!({}),
                };
                let Json::Object(look) = look else {
                    return Err(Fault::new(5));
                };
                self.excel.note(
                    "New cell styles are not in the list of styles. Cells have their looks as plain formatting.",
                );
                self.keep_style(&own, look)?;
                object(Thing::Feature(Feature::Style(own)))
            }
            "merge" => self.refuse("use other workbooks (Styles.Merge)"),
            _ => no_member(),
        }
    }

    fn keep_style(&mut self, name: &str, look: Map<String, Json>) -> Res<()> {
        let own = &mut self.excel.styles;
        if let Some(known) = own.iter_mut().find(|s| s.name.eq_ignore_ascii_case(name)) {
            (known.look, known.is_deleted) = (look, false);
            return Ok(());
        }
        if own.len() >= MAX_STYLES {
            return Err(Fault::limit("The macro makes too many cell styles."));
        }
        own.push(OwnStyle {
            name: name.to_owned(),
            look,
            is_deleted: false,
        });
        Ok(())
    }

    /// Changes the look of a style for the cells that get it from now on.
    fn change_style(&mut self, name: &str, new: Map<String, Json>) -> Res<()> {
        let mut look = self.style_look(name)?;
        let is_own = self
            .excel
            .styles
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(name));
        if !is_own {
            self.excel
                .note("Cells that have a cell style already keep their look when a macro changes the style.");
        }
        for (key, value) in new {
            match (look.get_mut(&key), value) {
                (Some(Json::Object(old)), Json::Object(new)) => old.extend(new),
                (_, value) => {
                    look.insert(key, value);
                }
            }
        }
        self.keep_style(name, look)
    }

    pub(super) fn style_get(&mut self, own: &str, name: &str, args: &Args) -> Res {
        let look = self.style_look(own)?;
        match name {
            "" | "name" | "namelocal" | "value" => Ok(own.into()),
            "builtin" => {
                let colors = &self.excel.book.model.theme.colors;
                Ok((built_in(own).is_some() || accent(own, colors).is_some()).into())
            }
            "numberformat" | "numberformatlocal" => {
                let format = look.get("number_format").and_then(Json::as_str);
                Ok(format.unwrap_or("General").into())
            }
            "font" | "interior" | "borders" => {
                args.all();
                object(Thing::Feature(Feature::StylePart(
                    own.to_owned(),
                    name.to_owned(),
                )))
            }
            "includenumber" | "includefont" | "includealignment" | "includeborder"
            | "includepatterns" | "includeprotection" => Ok(Value::Bool(true)),
            "delete" => {
                self.keep_style(own, Map::new())?;
                let deleted = self.excel.styles.iter_mut();
                for style in deleted.filter(|s| s.name.eq_ignore_ascii_case(own)) {
                    style.is_deleted = true;
                }
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Workbook),
            _ => no_member(),
        }
    }

    pub(super) fn style_put(&mut self, own: &str, name: &str, value: Value) -> Res<()> {
        let value = self.plain(value)?;
        let look = match name {
            "numberformat" | "numberformatlocal" => {
                json!({"number_format": self.text(&value)?})
            }
            "locked" => json!({"locked": self.truth(&value, true)?}),
            "formulahidden" => json!({"hide_formula": self.truth(&value, false)?}),
            "wraptext" => json!({"wrap": self.truth(&value, false)?}),
            "shrinktofit" => json!({"shrink": self.truth(&value, false)?}),
            "horizontalalignment" => {
                let align = match to_long(&value)? {
                    -4131 => "left",
                    -4108 => "center",
                    -4152 => "right",
                    5 => "fill",
                    -4130 | -4117 => "justify",
                    7 => "center_across",
                    _ => "general",
                };
                json!({"align": align})
            }
            "verticalalignment" => {
                let align = match to_long(&value)? {
                    -4160 => "top",
                    -4108 | -4130 | -4117 => "center",
                    _ => "bottom",
                };
                json!({"valign": align})
            }
            "includenumber" | "includefont" | "includealignment" | "includeborder"
            | "includepatterns" | "includeprotection" => {
                return self.leave_out(own, name, &value);
            }
            _ => return no_member(),
        };
        match look {
            Json::Object(look) => self.change_style(own, look),
            _ => Ok(()),
        }
    }

    /// Takes a part out of a style, so that cells keep what they have there.
    fn leave_out(&mut self, own: &str, name: &str, value: &Value) -> Res<()> {
        if self.truth(value, true)? {
            return Ok(());
        }
        let keys: &[&str] = match name {
            "includenumber" => &["number_format"],
            "includefont" => &[
                "font",
                "size",
                "bold",
                "italic",
                "underline",
                "strike",
                "color",
            ],
            "includealignment" => &["align", "valign", "wrap", "shrink"],
            "includeborder" => &["borders"],
            "includepatterns" => &["fill", "gradient"],
            _ => &["locked", "hide_formula"],
        };
        let mut look = self.style_look(own)?;
        look.retain(|key, _| !keys.contains(&key.as_str()));
        self.keep_style(own, look)
    }

    pub(super) fn style_part_get(&mut self, own: &str, part: &str, name: &str, args: &Args) -> Res {
        let look = self.style_look(own)?;
        let text = |key: &str| look.get(key).and_then(Json::as_str);
        let is_on = |key: &str| look.get(key).and_then(Json::as_bool).unwrap_or(false);
        let color =
            |text: Option<&str>, usual: [u8; 3]| color_number(text.and_then(hex).unwrap_or(usual));
        Ok(match (part, name) {
            ("borders", "" | "item") => {
                let [side] = args.bind(["index"])?;
                let side = self.long(&side, 0)?;
                return object(Thing::Feature(Feature::StylePart(
                    own.to_owned(),
                    format!("borders {side}"),
                )));
            }
            ("font", "bold" | "italic") => is_on(name).into(),
            ("font", "strikethrough") => is_on("strike").into(),
            ("font", "underline") => Value::Long(if is_on("underline") { 2 } else { -4142 }),
            ("font", "" | "name") => {
                let usual = &self.excel.book.model.style(0).font.name;
                text("font").unwrap_or(usual).into()
            }
            ("font", "size") => {
                let usual = f64::from(self.excel.book.model.style(0).font.size);
                look.get("size")
                    .and_then(Json::as_f64)
                    .unwrap_or(usual)
                    .into()
            }
            ("font", "color") => color(text("color"), [0; 3]),
            ("interior", "color") => color(text("fill"), [255; 3]),
            _ => return no_member(),
        })
    }

    pub(super) fn style_part_put(
        &mut self,
        own: &str,
        part: &str,
        name: &str,
        value: Value,
    ) -> Res<()> {
        if part == "font" {
            let look = self.font_look(name, value)?;
            return self.change_style(own, look);
        }
        if part == "interior" {
            let fill = self.fill_look(name, value)?;
            return match fill {
                Some(fill) => {
                    self.change_style(own, Map::from_iter([("fill".into(), fill.into())]))
                }
                None => Ok(()),
            };
        }
        // Borders of a style are on every cell that has it.
        let value = self.plain(value)?;
        let sides: &[&str] = match part.strip_prefix("borders ").and_then(|s| s.parse().ok()) {
            None => &[
                "left",
                "right",
                "top",
                "bottom",
                "inside_vertical",
                "inside_horizontal",
            ],
            Some(1 | 7 | -4131) => &["left", "inside_vertical"],
            Some(2 | 10 | -4152) => &["right", "inside_vertical"],
            Some(3 | 8 | -4160) => &["top", "inside_horizontal"],
            Some(4 | 9 | -4107) => &["bottom", "inside_horizontal"],
            Some(_) => return Ok(()),
        };
        let old = self.style_look(own)?;
        let old = old.get("borders").and_then(|b| b[sides[0]].as_str());
        let mut words = old.unwrap_or("none").split(' ');
        let kind = words.next().filter(|w| *w != "none").unwrap_or("thin");
        let color = words.next().unwrap_or("#000000");
        let line = match name {
            "" | "linestyle" | "value" | "weight" => {
                let number = to_long(&value)?;
                let (style, weight) = match name {
                    "weight" => (1, number),
                    _ => (number, 2),
                };
                match style {
                    -4142 | 0 => "none".to_owned(),
                    style => format!("{} {color}", super::looks::line_name(style, weight)?),
                }
            }
            "color" => format!("{kind} {}", color_text(&value)?),
            "themecolor" => format!("{kind} {}", self.theme_color(&value)?),
            "colorindex" => match super::looks::indexed(to_long(&value)?)? {
                none if none == "none" => format!("{kind} #000000"),
                color => format!("{kind} {color}"),
            },
            "tintandshade" => return Ok(()),
            _ => return no_member(),
        };
        let sides = sides
            .iter()
            .map(|s| ((*s).to_owned(), line.as_str().into()));
        let borders = Json::Object(sides.collect());
        self.change_style(own, Map::from_iter([("borders".into(), borders)]))
    }
}
