//! Fonts, fills, borders, and alignment.

use serde_json::{Map, Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{Range, Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{CellFill, Edge, Font, HAlign, LineStyle, Style, VAlign};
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

/// A member of Font, or none when there is no such member.
pub(super) fn font_value(font: &Font, name: &str) -> Option<Value> {
    Some(match name {
        "bold" => font.bold.into(),
        "italic" => font.italic.into(),
        "strikethrough" => font.strike.into(),
        "underline" => Value::Long(if font.underline { 2 } else { NONE }),
        "" | "name" => (&*font.name).into(),
        "size" => f64::from(font.size).into(),
        "color" => color_number(font.color.unwrap_or_default()),
        "colorindex" => index_of(font.color, AUTOMATIC),
        "fontstyle" => match (font.bold, font.italic) {
            (true, true) => "Bold Italic",
            (true, false) => "Bold",
            (false, true) => "Italic",
            _ => "Regular",
        }
        .into(),
        "superscript" => (font.script > 0).into(),
        "subscript" => (font.script < 0).into(),
        "tintandshade" => Value::Double(0.0),
        _ => return None,
    })
}

/// A member of Interior, or none when there is no such member.
pub(super) fn fill_value(fill: Option<&CellFill>, name: &str) -> Option<Value> {
    let color = fill.and_then(CellFill::color);
    Some(match name {
        "color" => color_number(color.unwrap_or([255; 3])),
        "colorindex" => index_of(color, NONE),
        "pattern" => Value::Long(match fill {
            Some(CellFill::Gradient(..)) => 4000,
            Some(CellFill::Solid(_)) => 1,
            None => NONE,
        }),
        "tintandshade" | "patterntintandshade" => Value::Double(0.0),
        // Patterns are read as one color.
        "patterncolor" => color_number([0; 3]),
        "patterncolorindex" => Value::Long(AUTOMATIC),
        _ => return None,
    })
}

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

pub(super) fn index_of(color: Option<[u8; 3]>, none: i32) -> Value {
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

/// How a line looks by its style and its weight in Excel.
pub(super) fn line_name(style: i32, weight: i32) -> Res<&'static str> {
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
        if name == "themecolor" {
            let color = self.font_get(range, "color")?;
            return self.theme_index(&color);
        }
        if font_value(&Font::default(), name).is_none() {
            return no_member();
        }
        self.common(range, |s, _| {
            font_value(&s.font, name).unwrap_or(Value::Null)
        })
    }

    pub(super) fn font_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        if name == "tintandshade" {
            // It makes the color that was set before lighter or darker.
            let amount = self.number(&value)?;
            let color = self.font_get(range, "color")?;
            if amount == 0.0 || matches!(color, Value::Null) {
                return Ok(());
            }
            let color = hex(&color_text(&color)?).unwrap_or_default();
            return self.look(range, "color", to_hex(tint(color, amount)).into());
        }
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
            "tintandshade" | "themefont" | "outlinefont" | "shadow" => {}
            "superscript" | "subscript" => {
                let script = match self.truth(&value, false)? {
                    true if name == "superscript" => "super",
                    true => "sub",
                    false => "none",
                };
                put("script", script.into());
            }
            _ => return no_member(),
        }
        Ok(look)
    }

    pub(super) fn theme_color(&mut self, value: &Value) -> Res<String> {
        // The numbers of macros start at 1, and otherwise they are those of the file. What macros
        // call the first dark color is the usual color of the paper.
        let index = usize::try_from(to_long(value)? - 1).ok();
        let colors = &self.excel.book.model.theme.colors;
        let color = index.and_then(|i| colors.get(i));
        Ok(to_hex(*color.ok_or_else(|| Fault::new(9))?))
    }

    /// The number of a color in the theme, or Null for other colors.
    fn theme_index(&self, color: &Value) -> Res {
        if matches!(color, Value::Null) {
            return Ok(Value::Null);
        }
        let color = hex(&color_text(color)?);
        let colors = &self.excel.book.model.theme.colors;
        let at = colors.iter().position(|c| Some(*c) == color);
        Ok(at.map_or(Value::Null, |i| (i + 1).into()))
    }

    pub(super) fn interior_get(&mut self, range: &Range, name: &str) -> Res {
        if name == "themecolor" {
            let color = self.interior_get(range, "color")?;
            return self.theme_index(&color);
        }
        if name == "gradient" && self.has_gradient(range)? {
            return object(Thing::Feature(Feature::Gradient(range.clone())));
        }
        if fill_value(None, name).is_none() {
            return no_member();
        }
        let read = |s: &Style| fill_value(s.fill.as_ref(), name);
        self.common(range, |s, _| read(s).unwrap_or(Value::Null))
    }

    pub(super) fn interior_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        let value = self.plain(value)?;
        if self.pattern_put(range, name, &value)? {
            return Ok(());
        }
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
                _ => return Err(Fault::excel("Only plain colors can be set here.")),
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
            "tintandshade" => {
                let amount = self.number(&value)?;
                let now = hex(&color_text(&Value::Long(old_color))?).unwrap_or_default();
                let color = color_number(tint(now, amount));
                if amount == 0.0
                    || self
                        .borders_get(range, side, "linestyle", &Args::default())?
                        .is_same(&Value::Long(NONE))
                {
                    return Ok(());
                }
                (old_style, old_weight, to_long(&color)?)
            }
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
