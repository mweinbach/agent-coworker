//! The fill, the line, and the letters of a part of a chart, in all the ways that Excel has to reach
//! them: Interior, Border, and Font from before 2007, and Format with its fills and lines.

use serde_json::{Value as Json, json};

use super::super::convert::{to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::chart_parts::{ChartPart, Part};
use super::charts::{LOOKS, plots};
use super::looks::{index_of, indexed};
use super::shape_looks::THEME;
use super::{Thing, color_number, color_text, no_member, object};
use crate::sheets::edit::chart_plots;
use crate::sheets::model::Rgb;
use crate::sheets::styles::{Palette, hex, tint, to_hex};
use crate::sheets::xml::Element;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Format,
    Fill,
    FillColor,
    Line,
    LineColor,
    Interior,
    Border,
    Font,
    FontFill,
    FontColor,
    Frame,
    Text,
}

/// The patterns of lines by their number in Excel, which starts at 1.
const DASHES: [&str; 12] = [
    "solid",
    "dot",
    "dot",
    "dash",
    "dash_dot",
    "dash_dot_dot",
    "long_dash",
    "long_dash_dot",
    "dash_dot_dot",
    "short_dash",
    "dot",
    "dash_dot",
];

impl Look {
    pub fn type_name(self) -> &'static str {
        match self {
            Self::Format => "ChartFormat",
            Self::Fill | Self::FontFill => "FillFormat",
            Self::FillColor | Self::LineColor | Self::FontColor => "ColorFormat",
            Self::Line => "LineFormat",
            Self::Interior => "Interior",
            Self::Border => "Border",
            Self::Font => "Font",
            Self::Frame => "TextFrame2",
            Self::Text => "Characters",
        }
    }

    /// The look that a member of a part leads to.
    pub fn named(part: Part, name: &str) -> Option<Self> {
        if matches!(
            part,
            Part::SeriesList
                | Part::Points(_)
                | Part::Trendlines(_)
                | Part::Groups
                | Part::Axes
                | Part::Group(_)
        ) {
            return None;
        }
        let has_letters = !matches!(
            part,
            Part::Series(_)
                | Part::Point(..)
                | Part::Trendline(..)
                | Part::Gridlines(..)
                | Part::Plot
        );
        Some(match name {
            "format" => Self::Format,
            "interior" => Self::Interior,
            "fill" => Self::Fill,
            "border" => Self::Border,
            "line" => Self::Line,
            "font" if has_letters => Self::Font,
            "characters" if has_letters => Self::Text,
            _ => return None,
        })
    }
}

/// The part whose marks have the fill of a series that is only a line.
fn is_line(root: &Element, nth: usize) -> bool {
    let plot = plots(root)
        .ok()
        .and_then(|area| chart_plots::plot_with(area, nth));
    plot.is_some_and(|p| matches!(p.local(), "lineChart" | "scatterChart" | "line3DChart"))
}

fn paint_of(shape: Option<&Element>, palette: &Palette) -> Option<Rgb> {
    palette.drawing_color(shape?.child("solidFill")?)
}

impl Machine<'_> {
    pub(super) fn chart_palette(&self) -> Palette {
        let mut palette = Palette::default();
        palette.theme = self.excel.book.model.theme.clone();
        palette
    }

    /// The color that a look has now. The outer value is nothing when the part does not say.
    fn painted(&mut self, own: &ChartPart, line: bool) -> Res<Option<Option<Rgb>>> {
        let root = self.chart_xml(&own.chart)?;
        let palette = self.chart_palette();
        let Some(part) = own.part.find(&root) else {
            return Ok(None);
        };
        let shape = match own.part {
            Part::Series(nth) | Part::Point(nth, _) if !line && is_line(&root, nth) => {
                part.path(&["marker", "spPr"])
            }
            _ => part.child("spPr"),
        };
        let shape = if line {
            shape.and_then(|s| s.child("ln"))
        } else {
            shape
        };
        let Some(shape) = shape else { return Ok(None) };
        if shape.child("noFill").is_some() {
            return Ok(Some(None));
        }
        Ok(paint_of(Some(shape), &palette).map(Some))
    }

    /// The color of a look when nothing else is chosen.
    fn usual_paint(&self, own: &ChartPart) -> Rgb {
        let theme = &self.excel.book.model.theme;
        match own.part {
            Part::Series(nth) | Part::Point(nth, _) | Part::Trendline(nth, _) => {
                theme.colors[4 + (nth - 1) % 6]
            }
            Part::Area | Part::Plot => [255; 3],
            _ => [0xD9; 3],
        }
    }

    fn letters_of_part(&mut self, own: &ChartPart) -> Res<Option<Element>> {
        let root = self.chart_xml(&own.chart)?;
        let Some(part) = own.part.find(&root) else {
            return Ok(None);
        };
        let typed = part.path(&["tx", "rich"]);
        let Some(text) = typed.or_else(|| part.child("txPr")) else {
            return Ok(None);
        };
        let mut found = None;
        text.walk(&mut |e| {
            // Letters that were typed say more than what the paragraph usually has.
            if matches!(e.local(), "rPr" | "defRPr")
                && (found.is_none() || e.local() == "rPr" && typed.is_some())
            {
                found = Some(e.clone());
            }
        });
        Ok(found)
    }

    pub(super) fn chart_look_get(
        &mut self,
        own: &ChartPart,
        look: Look,
        name: &str,
        args: &Args,
    ) -> Res {
        let next = |look: Look| {
            object(Thing::ChartPart(Box::new(ChartPart {
                look: Some(look),
                ..own.clone()
            })))
        };
        let yes = |value: bool| Value::Long(-i32::from(value));
        match (look, name) {
            (_, "parent") => self.chart_part(own.with(own.part)),
            (Look::Format, "fill") => next(Look::Fill),
            (Look::Format, "line") => next(Look::Line),
            (Look::Format, "textframe2") => next(Look::Frame),
            (Look::Fill, "forecolor") => next(Look::FillColor),
            (Look::Line, "forecolor") => next(Look::LineColor),
            (Look::Frame, "textrange") => next(Look::Text),
            (Look::Text, "characters") => {
                args.all();
                next(Look::Text)
            }
            (Look::Text, "font") => next(Look::Font),
            (Look::Font, "fill") => next(Look::FontFill),
            (Look::FontFill, "forecolor") => next(Look::FontColor),
            (Look::Fill | Look::FontFill, "solid") => Ok(Value::Empty),
            (Look::Fill, "userpicture" | "usertextured") => {
                self.refuse("use other files (Fill.UserPicture)")
            }
            (Look::Text, "" | "text" | "caption") => {
                self.chart_part_get(&own.with(own.part), "text", &Args::default())
            }
            (Look::Text, "count" | "length") => {
                let text = self.chart_part_get(&own.with(own.part), "text", &Args::default())?;
                Ok(to_text(&text)?.chars().count().into())
            }
            (Look::Fill, "visible") => {
                let painted = self.painted(own, false)?;
                Ok(yes(painted != Some(None)))
            }
            (Look::Line, "visible") => {
                let painted = self.painted(own, true)?;
                Ok(yes(painted != Some(None)))
            }
            (Look::Fill | Look::Line, "transparency") => Ok(Value::Double(0.0)),
            (Look::FillColor | Look::Interior, "" | "rgb" | "color" | "colorindex")
            | (Look::LineColor | Look::Border, "" | "rgb" | "color" | "colorindex") => {
                let is_line = matches!(look, Look::LineColor | Look::Border);
                let painted = self.painted(own, is_line)?;
                let color = painted.unwrap_or_else(|| Some(self.usual_paint(own)));
                Ok(match name {
                    "colorindex" => index_of(color, -4142),
                    _ => color_number(color.unwrap_or([255; 3])),
                })
            }
            (Look::Interior, "pattern") => {
                let painted = self.painted(own, false)?;
                Ok(Value::Long(if painted == Some(None) { -4142 } else { 1 }))
            }
            (Look::Border, "linestyle") => {
                let painted = self.painted(own, true)?;
                Ok(Value::Long(if painted == Some(None) { -4142 } else { 1 }))
            }
            (Look::Line | Look::Border, "weight") => {
                let root = self.chart_xml(&own.chart)?;
                let line = own.part.find(&root).and_then(|p| p.path(&["spPr", "ln"]));
                let points = line
                    .and_then(|l| l.number("w"))
                    .map_or(0.75, |w| w / 12_700.0);
                Ok(match look {
                    Look::Line => points.into(),
                    _ => Value::Long(match points {
                        w if w < 0.5 => 1,
                        w if w < 1.5 => 2,
                        w if w < 2.5 => -4138,
                        _ => 4,
                    }),
                })
            }
            (Look::Font, _) | (Look::FontColor, "" | "rgb") => {
                let letters = self.letters_of_part(own)?;
                let letters = letters.as_ref();
                let number = |name: &str| letters.and_then(|l| l.number(name));
                let is_on = |name: &str| letters.is_some_and(|l| l.flag(name, false));
                Ok(match name {
                    "" | "color" | "rgb" => {
                        let palette = self.chart_palette();
                        color_number(paint_of(letters, &palette).unwrap_or([0x59; 3]))
                    }
                    "size" => number("sz").map_or(10.0, |s| s / 100.0).into(),
                    "bold" => is_on("b").into(),
                    "italic" => is_on("i").into(),
                    "underline" => {
                        let line = letters.and_then(|l| l.attr("u"));
                        let is_on = line.is_some_and(|u| u != "none");
                        Value::Long(if is_on { 2 } else { -4142 })
                    }
                    "name" => {
                        let font = letters.and_then(|l| l.child("latin")?.attr("typeface"));
                        let usual = &self.excel.book.model.theme.minor_font;
                        font.unwrap_or_else(|| usual.to_string()).into()
                    }
                    "strikethrough" | "superscript" | "subscript" => Value::Bool(false),
                    "shadow" | "glow" | "line" => {
                        self.excel.note(LOOKS);
                        return object(Thing::Decoration);
                    }
                    _ => return no_member(),
                })
            }
            (
                Look::Fill,
                "onecolorgradient" | "twocolorgradient" | "presetgradient" | "patterned"
                | "presettextured" | "gradientstops" | "backcolor",
            )
            | (Look::Format, _)
            | (Look::Line | Look::FontFill, "backcolor")
            | (Look::Text, "paragraphformat")
            | (Look::Frame, "column" | "ruler" | "threed" | "warpformat") => {
                args.all();
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    fn paint(&mut self, own: &ChartPart, line: bool, color: String) -> Res<()> {
        let key = match own.part {
            _ if line => "line",
            Part::Series(nth) | Part::Point(nth, _) => {
                let root = self.chart_xml(&own.chart)?;
                if is_line(&root, nth) {
                    "marker_fill"
                } else {
                    "fill"
                }
            }
            _ => "fill",
        };
        self.change_part(own, key, color.into())
    }

    /// A color in one of the ways that Excel has for it.
    fn chart_color(&mut self, name: &str, value: &Value, now: Option<Rgb>) -> Res<Option<String>> {
        Ok(Some(match name {
            "" | "rgb" | "color" => color_text(value)?,
            "colorindex" => match to_long(value)? {
                -4105 => return Ok(None),
                number => indexed(number)?,
            },
            "schemecolor" => {
                // These numbers count through the same colors as ColorIndex, from another start.
                let number = to_long(value)?;
                indexed(if number >= 8 { number - 7 } else { number + 1 })?
            }
            "objectthemecolor" => {
                let at = usize::try_from(to_long(value)? - 1).ok();
                let place = at.and_then(|i| THEME.get(i));
                let place = place.ok_or_else(|| Fault::new(5))?;
                to_hex(self.excel.book.model.theme.colors[*place])
            }
            "tintandshade" | "brightness" => {
                let amount = to_double(value)?;
                match now {
                    Some(now) if amount != 0.0 => to_hex(tint(now, amount)),
                    _ => return Ok(None),
                }
            }
            _ => return no_member(),
        }))
    }

    pub(super) fn chart_look_put(
        &mut self,
        own: &ChartPart,
        look: Look,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let value = self.plain(value)?;
        let mut font = |key: &str, value: Json| {
            let mut fonts = json!({});
            fonts[key] = value;
            self.change_part(own, "font", fonts)
        };
        match (look, name) {
            (Look::Font, "size") => font("size", to_double(&value)?.into()),
            (Look::Font, "bold" | "italic") => {
                font(name, super::super::convert::to_bool(&value)?.into())
            }
            (Look::Font, "name") => font("font", (*to_text(&value)?).into()),
            (Look::Font, "underline" | "underlinestyle") => {
                let is_on = match &value {
                    Value::Bool(v) => *v,
                    value => !matches!(to_long(value)?, -4142 | 0),
                };
                font("underline", is_on.into())
            }
            (Look::Font, "fontstyle") => {
                let style = to_text(&value)?.to_lowercase();
                let is_bold = style.contains("bold");
                let is_italic = style.contains("italic") || style.contains("oblique");
                self.change_part(own, "font", json!({"bold": is_bold, "italic": is_italic}))
            }
            (Look::Font, "color" | "colorindex")
            | (
                Look::FontColor,
                "" | "rgb" | "objectthemecolor" | "schemecolor" | "brightness" | "tintandshade",
            ) => {
                let now = match name {
                    "brightness" | "tintandshade" => {
                        let now =
                            self.chart_look_get(own, Look::Font, "color", &Args::default())?;
                        hex(&color_text(&now)?)
                    }
                    _ => None,
                };
                match self.chart_color(name, &value, now)?.filter(|c| c != "none") {
                    Some(color) => self.change_part(own, "font", json!({"color": color})),
                    None => Ok(()),
                }
            }
            (Look::Text, "" | "text" | "caption") => {
                self.chart_part_put(&own.with(own.part), "text", value)
            }
            (Look::FillColor | Look::LineColor, _)
            | (Look::Interior | Look::Border, "color" | "colorindex") => {
                let is_line = matches!(look, Look::LineColor | Look::Border);
                let now = match name {
                    "brightness" | "tintandshade" => self.painted(own, is_line)?.flatten(),
                    _ => None,
                };
                match self.chart_color(name, &value, now)? {
                    Some(color) => self.paint(own, is_line, color),
                    None => Ok(()),
                }
            }
            (Look::Fill | Look::Line, "visible") => {
                let is_line = look == Look::Line;
                if !super::super::convert::to_bool(&value)? {
                    return self.paint(own, is_line, "none".into());
                }
                // Something that was not there comes back in the usual color.
                match self.painted(own, is_line)? {
                    Some(None) => {
                        let usual = to_hex(self.usual_paint(own));
                        self.paint(own, is_line, usual)
                    }
                    _ => Ok(()),
                }
            }
            (Look::Interior, "pattern") => match to_long(&value)? {
                -4142 => self.paint(own, false, "none".into()),
                1 | -4105 => Ok(()),
                _ => {
                    self.excel.note(LOOKS);
                    Ok(())
                }
            },
            (Look::Fill, "transparency") => {
                let share = to_double(&value)?;
                if share >= 1.0 {
                    return self.paint(own, false, "none".into());
                }
                if share > 0.0 {
                    self.excel.note("Parts of charts are not see-through here.");
                }
                Ok(())
            }
            (Look::Line, "weight") => {
                self.change_part(own, "line_width", to_double(&value)?.into())
            }
            (Look::Border, "weight") => {
                let points = match to_long(&value)? {
                    1 => 0.25,
                    -4138 => 2.0,
                    4 => 3.0,
                    _ => 0.75,
                };
                self.change_part(own, "line_width", points.into())
            }
            (Look::Line, "dashstyle") => {
                let at = usize::try_from(to_long(&value)? - 1).ok();
                let dash = at.and_then(|i| DASHES.get(i));
                self.change_part(own, "dash", (*dash.ok_or_else(|| Fault::new(5))?).into())
            }
            (Look::Border, "linestyle") => {
                let dash = match to_long(&value)? {
                    -4142 => return self.paint(own, true, "none".into()),
                    -4105 => return Ok(()),
                    -4115 => "dash",
                    -4118 => "dot",
                    4 => "dash_dot",
                    5 => "dash_dot_dot",
                    _ => "solid",
                };
                self.change_part(own, "dash", dash.into())
            }
            (Look::FontFill, "visible" | "transparency") => Ok(()),
            (
                Look::Font,
                "strikethrough" | "superscript" | "subscript" | "outlinefont" | "shadow"
                | "tintandshade" | "themefont" | "themecolor" | "background" | "baselineoffset"
                | "strike" | "caps" | "allcaps" | "smallcaps" | "kerning" | "spacing" | "nameascii"
                | "namecomplexscript" | "namefareast" | "nameother",
            )
            | (
                Look::Line,
                "style"
                | "transparency"
                | "insetpen"
                | "pattern"
                | "beginarrowheadstyle"
                | "endarrowheadstyle"
                | "beginarrowheadlength"
                | "endarrowheadlength"
                | "beginarrowheadwidth"
                | "endarrowheadwidth",
            )
            | (Look::Border | Look::Interior, "tintandshade" | "themecolor")
            | (
                Look::Interior,
                "patterncolor" | "patterncolorindex" | "patterntintandshade" | "invertifnegative",
            )
            | (Look::Fill, "rotatewithobject" | "gradientangle" | "texturetile")
            | (
                Look::Frame,
                "marginleft" | "marginright" | "margintop" | "marginbottom" | "wordwrap"
                | "autosize" | "orientation" | "verticalanchor" | "horizontalanchor",
            ) => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }
}
