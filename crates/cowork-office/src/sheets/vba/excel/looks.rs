//! Fonts, fills, borders, and alignment.

use serde_json::{Map, Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{Range, Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{CellFill, Edge, HAlign, LineStyle, VAlign};
use crate::sheets::styles::{hex, tint, to_hex};

const NONE: i32 = -4142;
const AUTOMATIC: i32 = -4105;

/// The 56 colors that have a number in Excel.
const PALETTE: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000,
    0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366,
    0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00,
    0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99,
    0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900,
    0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366,
    0x333399, 0x333333,
];

/// The color with a number, as the "format" operation takes it.
pub(super) fn indexed(index: i32) -> Res<String> {
    if matches!(index, NONE | AUTOMATIC | 0) {
        return Ok("none".into());
    }
    let color = usize::try_from(index - 1).ok().and_then(|i| PALETTE.get(i));
    color
        .map(|c| format!("#{c:06X}"))
        .ok_or_else(|| Fault::new(9))
}

fn index_of(color: Option<[u8; 3]>, none: i32) -> Value {
    let Some(color) = color else {
        return Value::Long(none);
    };
    let distance = |c: u32| {
        let part = |shift: u32, own: u8| (i64::from(c >> shift & 255) - i64::from(own)).pow(2);
        part(16, color[0]) + part(8, color[1]) + part(0, color[2])
    };
    let nearest = (0..PALETTE.len()).min_by_key(|i| distance(PALETTE[*i]));
    Value::Long(nearest.map_or(none, |i| i as i32 + 1))
}

/// The places of the colors of the theme by their number in macros.
const THEME: [usize; 12] = [1, 0, 3, 2, 4, 5, 6, 7, 8, 9, 10, 11];

/// How a line looks by its style and its weight in Excel.
fn line_name(style: i32, weight: i32) -> Res<&'static str> {
    Ok(match (style, weight) {
        (-4119, _) => "double",
        (-4118, _) => "dotted",
        (-4115, -4138) => "mediumDashed",
        (-4115, _) => "dashed",
        (4, -4138) => "mediumDashDot",
        (4, _) => "dashDot",
        (5, -4138) => "mediumDashDotDot",
        (5, _) => "dashDotDot",
        (13, _) => "slantDashDot",
        (_, 1) => "hair",
        (_, -4138) => "medium",
        (_, 4) => "thick",
        (_, 2) => "thin",
        _ => return Err(Fault::new(5)),
    })
}

fn line_numbers(style: LineStyle) -> (i32, i32) {
    match style {
        LineStyle::Hair => (1, 1),
        LineStyle::Dotted => (-4118, 2),
        LineStyle::Dashed => (-4115, 2),
        LineStyle::DashDot => (4, 2),
        LineStyle::DashDotDot => (5, 2),
        LineStyle::Thin => (1, 2),
        LineStyle::Medium => (1, -4138),
        LineStyle::MediumDashed => (-4115, -4138),
        LineStyle::MediumDashDot => (4, -4138),
        LineStyle::MediumDashDotDot => (5, -4138),
        LineStyle::SlantDashDot => (13, -4138),
        LineStyle::Double => (-4119, 4),
        LineStyle::Thick => (1, 4),
    }
}

impl Machine<'_> {
    pub(super) fn font_get(&mut self, range: &Range, name: &str) -> Res {
        match name {
            "bold" => self.common(range, |s, _| s.font.bold.into()),
            "italic" => self.common(range, |s, _| s.font.italic.into()),
            "strikethrough" => self.common(range, |s, _| s.font.strike.into()),
            "underline" => self.common(range, |s, _| {
                Value::Long(if s.font.underline { 2 } else { NONE })
            }),
            "" | "name" => self.common(range, |s, _| (&*s.font.name).into()),
            "size" => self.common(range, |s, _| f64::from(s.font.size).into()),
            "color" => self.common(range, |s, _| color_number(s.font.color.unwrap_or_default())),
            "colorindex" => self.common(range, |s, _| index_of(s.font.color, AUTOMATIC)),
            "fontstyle" => self.common(range, |s, _| {
                match (s.font.bold, s.font.italic) {
                    (true, true) => "Bold Italic",
                    (true, false) => "Bold",
                    (false, true) => "Italic",
                    _ => "Regular",
                }
                .into()
            }),
            "superscript" => self.common(range, |s, _| (s.font.script > 0).into()),
            "subscript" => self.common(range, |s, _| (s.font.script < 0).into()),
            "tintandshade" => Ok(Value::Double(0.0)),
            _ => no_member(),
        }
    }

    pub(super) fn font_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        for (key, value) in self.font_look(name, value)? {
            self.look(range, &key, value)?;
        }
        Ok(())
    }

    /// What a member of Font changes, with the keys of the "format" operation.
    pub(super) fn font_look(&mut self, name: &str, value: Value) -> Res<Map<String, Json>> {
        let value = self.plain(value)?;
        let mut look = Map::new();
        let mut put = |key: &str, value: Json| look.insert(key.to_owned(), value);
        match name {
            "bold" | "italic" => {
                put(name, self.truth(&value, false)?.into());
            }
            "strikethrough" => {
                put("strike", self.truth(&value, false)?.into());
            }
            "underline" => {
                let is_on = match &value {
                    Value::Bool(v) => *v,
                    value => to_long(value)? != NONE,
                };
                put("underline", is_on.into());
            }
            "name" => {
                put("font", self.text(&value)?.into());
            }
            "size" => {
                put("size", self.number(&value)?.into());
            }
            "color" => {
                put("color", color_text(&value)?.into());
            }
            "colorindex" => {
                put("color", indexed(to_long(&value)?)?.into());
            }
            "themecolor" => {
                put("color", self.theme_color(&value)?.into());
            }
            "fontstyle" => {
                let style = self.text(&value)?.to_lowercase();
                put("bold", style.contains("bold").into());
                put("italic", style.contains("italic").into());
            }
            // These come with recorded macros and are nearly always the usual ones.
            "tintandshade" | "themefont" | "superscript" | "subscript" | "outlinefont"
            | "shadow" => {
                if !matches!(&value, Value::Bool(false)) && name.ends_with("script") {
                    return Err(Fault::excel(
                        "Small raised or lowered letters cannot be set here.",
                    ));
                }
            }
            _ => return no_member(),
        }
        Ok(look)
    }

    fn theme_color(&mut self, value: &Value) -> Res<String> {
        let index = usize::try_from(to_long(value)? - 1).ok();
        let place = index
            .and_then(|i| THEME.get(i))
            .ok_or_else(|| Fault::new(9))?;
        Ok(to_hex(self.excel.book.model.theme.colors[*place]))
    }

    pub(super) fn interior_get(&mut self, range: &Range, name: &str) -> Res {
        match name {
            "color" => self.common(range, |s, _| {
                color_number(
                    s.fill
                        .as_ref()
                        .and_then(CellFill::color)
                        .unwrap_or([255; 3]),
                )
            }),
            "colorindex" => self.common(range, |s, _| {
                index_of(s.fill.as_ref().and_then(CellFill::color), NONE)
            }),
            "pattern" => self.common(range, |s, _| {
                Value::Long(if s.fill.is_some() { 1 } else { NONE })
            }),
            "tintandshade" => Ok(Value::Double(0.0)),
            _ => no_member(),
        }
    }

    pub(super) fn interior_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        if name == "tintandshade" {
            // It makes the color that was set before lighter or darker.
            let amount = self.number(&value)?;
            let color = self.interior_get(range, "color")?;
            let has_fill = !matches!(self.interior_get(range, "colorindex")?, Value::Long(NONE));
            if amount == 0.0 || !has_fill || matches!(color, Value::Null) {
                return Ok(());
            }
            let color = hex(&color_text(&color)?).unwrap_or_default();
            return self.look(range, "fill", to_hex(tint(color, amount)).into());
        }
        match self.fill_look(name, value)? {
            Some(fill) => self.look(range, "fill", fill.into()),
            None => Ok(()),
        }
    }

    /// The fill that a member of Interior asks for.
    pub(super) fn fill_look(&mut self, name: &str, value: Value) -> Res<Option<String>> {
        let value = self.plain(value)?;
        Ok(match name {
            "color" => Some(color_text(&value)?),
            "colorindex" => Some(indexed(to_long(&value)?)?),
            "themecolor" => Some(self.theme_color(&value)?),
            "pattern" => match to_long(&value)? {
                NONE => Some("none".into()),
                1 => None,
                _ => {
                    return Err(Fault::excel(
                        "Patterns cannot be set here, only plain colors.",
                    ));
                }
            },
            "tintandshade" | "patterntintandshade" | "patterncolorindex" | "patterncolor" => None,
            _ => return no_member(),
        })
    }

    pub(super) fn borders_get(
        &mut self,
        range: &Range,
        side: Option<i32>,
        name: &str,
        args: &Args,
    ) -> Res {
        if side.is_none() && matches!(name, "" | "item") {
            let [side] = args.bind(["index"])?;
            let side = self.long(&side, 0)?;
            return object(Thing::Borders(range.clone(), Some(side)));
        }
        let edge = |style: &crate::sheets::model::Style| -> Option<Edge> {
            let b = &style.borders;
            match side {
                Some(5) => b.diagonal_down,
                Some(6) => b.diagonal_up,
                Some(7 | 1) => b.left,
                Some(8 | 3) => b.top,
                Some(9 | 4 | 12) => b.bottom,
                Some(10 | 2 | 11) => b.right,
                _ => b.left.and(b.right).and(b.top).and(b.bottom),
            }
        };
        match name {
            "" | "linestyle" => self.common(range, |s, _| {
                Value::Long(edge(s).map_or(NONE, |e| line_numbers(e.style).0))
            }),
            "weight" => self.common(range, |s, _| {
                Value::Long(edge(s).map_or(2, |e| line_numbers(e.style).1))
            }),
            "color" => self.common(range, |s, _| {
                color_number(edge(s).map_or([0; 3], |e| e.color))
            }),
            "colorindex" => self.common(range, |s, _| index_of(edge(s).map(|e| e.color), NONE)),
            "count" => Ok(Value::Long(6)),
            _ => no_member(),
        }
    }

    pub(super) fn borders_put(
        &mut self,
        range: &Range,
        side: Option<i32>,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let value = self.plain(value)?;
        // What was set before stays, such as the color when only the weight changes.
        let known = |m: &mut Self, name: &str, default: i32| -> Res<i32> {
            match m.borders_get(range, side, name, &Args::default())? {
                Value::Long(v) if v != NONE => Ok(v),
                _ => Ok(default),
            }
        };
        let old_style = known(self, "linestyle", 1)?;
        let old_weight = known(self, "weight", 2)?;
        let old_color = known(self, "color", 0)?;
        let (style, weight, color) = match name {
            "" | "linestyle" | "value" => (to_long(&value)?, old_weight, old_color),
            "weight" => (old_style, to_long(&value)?, old_color),
            "color" => {
                color_text(&value)?;
                (old_style, old_weight, to_long(&value)?)
            }
            "colorindex" => {
                let index = to_long(&value)?;
                let color = if matches!(index, NONE | AUTOMATIC) {
                    "#000000".into()
                } else {
                    indexed(index)?
                };
                let number = color_number(hex(&color).unwrap_or_default());
                (old_style, old_weight, to_long(&number)?)
            }
            "themecolor" => {
                let color = self.theme_color(&value)?;
                (
                    old_style,
                    old_weight,
                    to_long(&color_number(hex(&color).unwrap_or_default()))?,
                )
            }
            "tintandshade" => return Ok(()),
            _ => return no_member(),
        };
        let line = if matches!(style, NONE | 0) {
            "none".to_owned()
        } else {
            format!(
                "{} {}",
                line_name(style, weight)?,
                color_text(&Value::Long(color))?
            )
        };
        self.draw_borders(range, side, &line)
    }

    /// Draws a line such as `thin #000000` on one side or on all of them.
    pub(super) fn draw_borders(&mut self, range: &Range, side: Option<i32>, line: &str) -> Res<()> {
        let keys: &[&str] = match side {
            None => &["all"],
            Some(7) => &["left"],
            Some(8) => &["top"],
            Some(9) => &["bottom"],
            Some(10) => &["right"],
            Some(11) => &["inside_vertical"],
            Some(12) => &["inside_horizontal"],
            // Numbers from old versions mean the side of every cell.
            Some(1) => &["left", "inside_vertical"],
            Some(2) => &["right", "inside_vertical"],
            Some(3) => &["top", "inside_horizontal"],
            Some(4) => &["bottom", "inside_horizontal"],
            Some(5 | 6) if line == "none" => return Ok(()),
            Some(5 | 6) => return Err(Fault::excel("Diagonal lines cannot be drawn here.")),
            Some(_) => return Err(Fault::new(5)),
        };
        let sides: Map<String, Json> = keys
            .iter()
            .map(|k| ((*k).to_owned(), json!(line)))
            .collect();
        self.look(range, "borders", Json::Object(sides))
    }

    /// The cell styles of Excel, written as plain formatting.
    pub(super) fn cell_style_put(&mut self, range: &Range, value: Value) -> Res<()> {
        const MONEY: &str = r#"_($* #,##0.00_);_($* \(#,##0.00\);_($* "-"??_);_(@_)"#;
        const WHOLE_MONEY: &str = r#"_($* #,##0_);_($* \(#,##0\);_($* "-"_);_(@_)"#;
        let name = self.text(&value)?.to_string();
        let look = match name.to_lowercase().as_str() {
            "normal" => return self.clear(range, "formats").map(|_| ()),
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
            _ => {
                return Err(Fault::excel(format!(
                    "The cell style \"{name}\" is not known here."
                )));
            }
        };
        let Json::Object(look) = look else {
            return Ok(());
        };
        for area in range.all()? {
            self.charge_steps(area.cells().min(200_000) as usize / 8)?;
            self.excel.book.look(range.sheet, area, look.clone())?;
        }
        Ok(())
    }

    pub(super) fn alignment_get(&mut self, range: &Range, name: &str) -> Res {
        self.common(range, |s, _| match name {
            "horizontalalignment" => Value::Long(match s.align.horizontal {
                HAlign::General => 1,
                HAlign::Left => -4131,
                HAlign::Center => -4108,
                HAlign::Right => -4152,
                HAlign::Fill => 5,
                HAlign::Justify => -4130,
                HAlign::CenterAcross => 7,
            }),
            "verticalalignment" => Value::Long(match s.align.vertical {
                VAlign::Top => -4160,
                VAlign::Center => -4108,
                VAlign::Bottom => -4107,
            }),
            "wraptext" => s.align.wrap.into(),
            "shrinktofit" => s.align.shrink.into(),
            "indentlevel" => Value::Long(s.align.indent.into()),
            _ => Value::Long(match s.align.rotation {
                0 => -4128,
                255 => -4166,
                degrees => degrees.into(),
            }),
        })
    }

    pub(super) fn alignment_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        let value = self.plain(value)?;
        let (key, value): (&str, Json) = match name {
            "horizontalalignment" => {
                let align = match to_long(&value)? {
                    1 => "general",
                    -4131 => "left",
                    -4108 => "center",
                    -4152 => "right",
                    5 => "fill",
                    -4130 | -4117 => "justify",
                    7 => "center_across",
                    _ => return Err(Fault::new(5)),
                };
                ("align", align.into())
            }
            "verticalalignment" => {
                let align = match to_long(&value)? {
                    -4160 => "top",
                    -4108 | -4130 | -4117 => "center",
                    -4107 => "bottom",
                    _ => return Err(Fault::new(5)),
                };
                ("valign", align.into())
            }
            "wraptext" => ("wrap", self.truth(&value, false)?.into()),
            "shrinktofit" => ("shrink", self.truth(&value, false)?.into()),
            "indentlevel" => ("indent", self.long(&value, 0)?.clamp(0, 250).into()),
            _ => {
                let rotation = match to_long(&value)? {
                    -4128 => 0,
                    -4171 => 90,
                    -4170 => -90,
                    -4166 => 255,
                    degrees => degrees,
                };
                ("rotation", rotation.into())
            }
        };
        self.look(range, key, value)
    }
}
