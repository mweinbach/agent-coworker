//! The parts of a shape: its text with its font, its fill, and its line.

use serde_json::Value as Json;

use super::super::convert::{to_double, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::comments::{NOTE_LOOKS, spliced};
use super::features::Feature;
use super::looks::indexed;
use super::{Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{DrawingKind, HAlign, Shape};
use crate::sheets::styles::{hex, tint, to_hex};

const LEFT_OUT: &str = "Some looks of shapes, such as shadows, were left out.";

/// Letters of a text, by the number of the first one and how many there are.
type Letters = Option<(i32, i32)>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Frame,
    Text(Letters),
    Font(Letters),
    FontFill(Letters),
    FontColor(Letters),
    Paragraph,
    Fill,
    FillColor,
    Line,
    LineColor,
}

impl Part {
    pub fn type_name(self) -> &'static str {
        match self {
            Self::Frame => "TextFrame",
            Self::Text(_) => "Characters",
            Self::Font(_) => "Font",
            Self::Paragraph => "ParagraphFormat",
            Self::Fill | Self::FontFill(_) => "FillFormat",
            Self::Line => "LineFormat",
            Self::FontColor(_) | Self::FillColor | Self::LineColor => "ColorFormat",
        }
    }

    /// Whether it is of a class of newer versions, by its name in lower case.
    pub fn is_a(self, class: &str) -> bool {
        match self {
            Self::Frame => class == "textframe2",
            Self::Text(_) => class == "textrange2",
            Self::Font(_) => class == "font2",
            _ => false,
        }
    }
}

/// The patterns of lines by their number in Excel, which starts at 1.
const DASHES: [&str; 12] = [
    "solid",
    "sysDot",
    "sysDot",
    "dash",
    "dashDot",
    "lgDashDotDot",
    "lgDash",
    "lgDashDot",
    "lgDashDotDot",
    "sysDash",
    "sysDot",
    "sysDashDot",
];

/// The places of the colors of the theme by their number for shapes, which starts at 1.
pub(super) const THEME: [usize; 16] = [1, 0, 3, 2, 4, 5, 6, 7, 8, 9, 10, 11, 1, 0, 3, 2];

impl Machine<'_> {
    /// What Characters or TextRange means with its arguments.
    pub(super) fn letters(&mut self, args: &Args) -> Res<Part> {
        let [start, length] = args.bind(["start", "length"])?;
        if start.is_missing() && length.is_missing() {
            return Ok(Part::Text(None));
        }
        let start = self.long(&start, 1)?.max(1);
        Ok(Part::Text(Some((start, self.long(&length, i32::MAX)?))))
    }

    fn part_shape(&mut self, thing: &Thing) -> Res<Shape> {
        match thing {
            Thing::Feature(Feature::Shape(at)) => Ok(match self.drawing_of(*at)?.kind {
                DrawingKind::Shape(shape) => *shape,
                _ => Shape::default(),
            }),
            Thing::Feature(Feature::NoteBox(range)) => Ok(Shape {
                text: self.note_text_get(range)?,
                ..Shape::default()
            }),
            Thing::Feature(Feature::Shapes(shapes)) => match &**shapes {
                [first, ..] => self.part_shape(first),
                [] => Err(Fault::with(424, "There are no shapes.")),
            },
            _ => Ok(Shape::default()),
        }
    }

    /// Changes a look of the shape or the shapes that a part belongs to.
    fn part_look(&mut self, thing: &Thing, key: &str, value: Json) -> Res<()> {
        match thing {
            Thing::Feature(Feature::Shape(at)) => self.change_shape(*at, key, value),
            Thing::Feature(Feature::NoteBox(range)) => match (key, &value) {
                ("text", Json::String(text)) => self.note_text_put(range, text),
                _ => {
                    self.excel.note(NOTE_LOOKS);
                    Ok(())
                }
            },
            Thing::Feature(Feature::Shapes(shapes)) => {
                for shape in shapes.iter() {
                    self.part_look(shape, key, value.clone())?;
                }
                Ok(())
            }
            _ => {
                self.excel.note(LEFT_OUT);
                Ok(())
            }
        }
    }

    /// Whether some letters are all of a text. A shape has one look for all of its text here.
    fn is_whole_text(&mut self, thing: &Thing, letters: Letters) -> Res<bool> {
        let Some((start, length)) = letters else {
            return Ok(true);
        };
        let count = self.part_shape(thing)?.text.chars().count();
        Ok(start == 1 && length as i64 >= count as i64)
    }

    pub(super) fn shape_part_get(
        &mut self,
        thing: &Thing,
        part: &Part,
        name: &str,
        args: &Args,
    ) -> Res {
        let own = |part: Part| {
            object(Thing::Feature(Feature::ShapePart(
                Box::new(thing.clone()),
                part,
            )))
        };
        if name == "parent" {
            return object(thing.clone());
        }
        match (*part, name) {
            (Part::Frame, "characters" | "textrange") => {
                let letters = self.letters(args)?;
                own(letters)
            }
            (Part::Text(_), "characters") => {
                let letters = self.letters(args)?;
                own(letters)
            }
            (Part::Text(letters), "font") => own(Part::Font(letters)),
            (Part::Text(_), "paragraphformat") => own(Part::Paragraph),
            (Part::Text(_), "insertafter" | "insertbefore") => {
                let [text] = args.bind(["newtext"])?;
                let text = self.text(&text)?;
                let old = self.part_shape(thing)?.text;
                let new = match name {
                    "insertafter" => old + &text,
                    _ => text + &old,
                };
                self.part_look(thing, "text", new.into())?;
                own(Part::Text(None))
            }
            (Part::Text(_), "delete") => {
                self.shape_part_put(thing, part, "text", "".into())?;
                Ok(Value::Empty)
            }
            (Part::Font(letters), "fill") => own(Part::FontFill(letters)),
            (Part::FontFill(letters), "forecolor") => own(Part::FontColor(letters)),
            (Part::Fill, "forecolor") => own(Part::FillColor),
            (Part::Line, "forecolor") => own(Part::LineColor),
            (Part::Fill | Part::FontFill(_), "solid") => {
                args.all();
                Ok(Value::Empty)
            }
            (Part::Fill, "usertextured" | "userpicture") => {
                self.refuse("use other files (Fill.UserPicture)")
            }
            (
                Part::Fill,
                "onecolorgradient" | "twocolorgradient" | "presetgradient" | "patterned"
                | "presettextured" | "gradientstops" | "backcolor",
            )
            | (Part::Line, "backcolor") => {
                args.all();
                self.excel
                    .note("Shapes were filled with one color where the macro asks for several.");
                object(Thing::Decoration)
            }
            (Part::Font(_), "line" | "shadow" | "glow" | "reflection")
            | (Part::FontFill(_), "backcolor")
            | (Part::Frame, "ruler" | "column" | "threed" | "warpformat")
            | (Part::Paragraph, "bullet" | "tabstops") => {
                self.excel.note(LEFT_OUT);
                object(Thing::Decoration)
            }
            _ => {
                let shape = self.part_shape(thing)?;
                self.part_fact(&shape, *part, name)
            }
        }
    }

    fn part_fact(&mut self, shape: &Shape, part: Part, name: &str) -> Res {
        let yes = |value: bool| Value::Long(-i32::from(value));
        Ok(match (part, name) {
            (Part::Frame, "hastext") => yes(!shape.text.is_empty()),
            (Part::Frame, "text" | "caption") => shape.text.as_str().into(),
            (Part::Frame, "horizontalalignment") => Value::Long(match shape.align {
                HAlign::Center => -4108,
                HAlign::Right => -4152,
                HAlign::Justify => -4130,
                _ => -4131,
            }),
            (Part::Frame, "verticalalignment" | "verticalanchor") => {
                let is_new = name == "verticalanchor";
                Value::Long(match (shape.is_centered, shape.is_at_bottom) {
                    (true, _) if is_new => 3,
                    (true, _) => -4108,
                    (_, true) if is_new => 4,
                    (_, true) => -4107,
                    _ if is_new => 1,
                    _ => -4160,
                })
            }
            (Part::Frame, "wordwrap") => yes(true),
            (Part::Frame, "autosize") => Value::Bool(false),
            (Part::Text(letters), "" | "text" | "caption") => {
                let (start, length) = letters.unwrap_or((1, i32::MAX));
                let text = shape.text.chars().skip(start as usize - 1);
                text.take(length.max(0) as usize).collect::<String>().into()
            }
            (Part::Text(_), "count" | "length") => shape.text.chars().count().into(),
            (Part::Paragraph, "alignment") => Value::Long(match shape.align {
                HAlign::Center => 2,
                HAlign::Right => 3,
                HAlign::Justify => 4,
                _ => 1,
            }),
            (Part::Font(_), "" | "name") => {
                let usual = &self.excel.book.model.theme.minor_font;
                shape.font.as_deref().unwrap_or(usual).into()
            }
            (Part::Font(_), "size") => f64::from(shape.size.unwrap_or(11.0)).into(),
            (Part::Font(_), "bold") => shape.bold.into(),
            (Part::Font(_), "italic") => shape.italic.into(),
            (Part::Font(_), "underline") => Value::Long(if shape.underline { 2 } else { -4142 }),
            (Part::Font(_), "color") | (Part::FontColor(_), "" | "rgb") => {
                color_number(shape.color.unwrap_or_default())
            }
            (Part::Fill, "visible") => yes(shape.fill.is_some()),
            (Part::Fill, "transparency") => f64::from(shape.transparency).into(),
            (Part::FillColor, "" | "rgb") | (Part::Fill, "color") => {
                color_number(shape.fill.unwrap_or([255; 3]))
            }
            (Part::Line, "visible") => yes(shape.line.is_some()),
            (Part::Line, "weight") => f64::from(shape.weight).into(),
            (Part::Line, "dashstyle") => {
                let dash = shape.dash.as_deref().unwrap_or("solid");
                let number = DASHES.iter().position(|d| *d == dash);
                number.map_or(1, |i| i + 1).into()
            }
            (Part::Line, "beginarrowheadstyle") => Value::Long(1 + i32::from(shape.arrows[0])),
            (Part::Line, "endarrowheadstyle") => Value::Long(1 + i32::from(shape.arrows[1])),
            (Part::LineColor, "" | "rgb") | (Part::Line, "color") => {
                color_number(shape.line.unwrap_or_default())
            }
            (
                Part::FillColor | Part::LineColor | Part::FontColor(_),
                "tintandshade" | "brightness",
            ) => Value::Double(0.0),
            (Part::FillColor | Part::LineColor | Part::FontColor(_), "type") => Value::Long(1),
            _ => return no_member(),
        })
    }

    pub(super) fn shape_part_put(
        &mut self,
        thing: &Thing,
        part: &Part,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let value = self.plain(value)?;
        let letters = match *part {
            Part::Font(letters) | Part::FontFill(letters) | Part::FontColor(letters) => letters,
            _ => None,
        };
        if !self.is_whole_text(thing, letters)? {
            self.excel
                .note("Letters inside of a shape have the look of its whole text.");
            return Ok(());
        }
        let look: (&str, Json) = match (*part, name) {
            (Part::Frame | Part::Text(None), "" | "text" | "caption" | "value") => {
                ("text", self.text(&value)?.into())
            }
            (Part::Text(Some((start, length))), "" | "text" | "caption") => {
                let new = self.text(&value)?;
                let old = self.part_shape(thing)?.text;
                let start = start as usize;
                let kept = old.chars().take(start - 1);
                let rest = old.chars().skip(start - 1 + length.max(0) as usize);
                let left: String = kept.chain(rest).collect();
                let text = spliced(&left, &new, Some(start as i32), false);
                ("text", text.into())
            }
            (Part::Frame, "horizontalalignment") => {
                let align = match to_long(&value)? {
                    -4108 => "center",
                    -4152 => "right",
                    -4130 | -4117 => "justify",
                    _ => "left",
                };
                ("align", align.into())
            }
            (Part::Frame, "verticalalignment" | "verticalanchor") => {
                let align = match to_long(&value)? {
                    -4108 | 3 => "center",
                    -4107 | 4 => "bottom",
                    _ => "top",
                };
                ("valign", align.into())
            }
            (Part::Paragraph, "alignment") => {
                let align = match to_long(&value)? {
                    2 => "center",
                    3 => "right",
                    4 | 5 => "justify",
                    _ => "left",
                };
                ("align", align.into())
            }
            (Part::Frame, "autosize") => {
                let is_on = match &value {
                    Value::Bool(v) => *v,
                    value => to_long(value)? == 1,
                };
                if let Thing::Feature(Feature::NoteBox(range)) = thing
                    && is_on
                {
                    return self.fit_note(range);
                }
                return Ok(());
            }
            (Part::Font(_), "" | "name") => ("font", self.text(&value)?.into()),
            (Part::Font(_), "size") => ("size", self.number(&value)?.into()),
            (Part::Font(_), "bold" | "italic") => (name, self.truth(&value, false)?.into()),
            (Part::Font(_), "underline" | "underlinestyle") => {
                let is_on = match &value {
                    Value::Bool(v) => *v,
                    value => !matches!(to_long(value)?, -4142 | 0),
                };
                ("underline", is_on.into())
            }
            (Part::Font(_), "color") => ("color", color_text(&value)?.into()),
            (Part::Font(_), "colorindex") => ("color", solid(indexed(to_long(&value)?)?)),
            (Part::FontColor(_) | Part::FillColor | Part::LineColor, name) => {
                return self.shape_color_put(thing, *part, name, &value);
            }
            (Part::Fill, "color") => ("fill", color_text(&value)?.into()),
            (Part::Fill, "colorindex") => ("fill", indexed(to_long(&value)?)?.into()),
            (Part::Line, "color") => ("line", color_text(&value)?.into()),
            (Part::Line, "colorindex") => ("line", indexed(to_long(&value)?)?.into()),
            (Part::Fill | Part::Line, "visible") => {
                let key = if *part == Part::Fill { "fill" } else { "line" };
                if !self.truth(&value, true)? {
                    (key, "none".into())
                } else {
                    let shape = self.part_shape(thing)?;
                    let has = if key == "fill" {
                        shape.fill
                    } else {
                        shape.line
                    };
                    if has.is_some() {
                        return Ok(());
                    }
                    // Something that was not there comes back in the color of the theme.
                    let color = self.excel.book.model.theme.colors[4];
                    (key, to_hex(color).into())
                }
            }
            (Part::Fill, "transparency") => {
                ("transparency", self.number(&value)?.clamp(0.0, 1.0).into())
            }
            (Part::Line, "weight") => ("line_width", self.number(&value)?.into()),
            (Part::Line, "dashstyle") => {
                let at = usize::try_from(to_long(&value)? - 1).ok();
                let dash = at.and_then(|i| DASHES.get(i));
                ("dash", (*dash.ok_or_else(|| Fault::new(5))?).into())
            }
            (Part::Line, "beginarrowheadstyle" | "endarrowheadstyle") => {
                let key = if name.starts_with("begin") {
                    "start_arrow"
                } else {
                    "end_arrow"
                };
                (key, (to_long(&value)? > 1).into())
            }
            (Part::FontFill(_), "visible" | "transparency") => return Ok(()),
            (
                Part::Frame,
                "marginleft" | "marginright" | "margintop" | "marginbottom" | "automargins"
                | "wordwrap" | "orientation" | "readingorder" | "horizontaloverflow"
                | "verticaloverflow" | "horizontalanchor" | "nottext" | "pathformat",
            )
            | (
                Part::Font(_),
                "strikethrough" | "superscript" | "subscript" | "fontstyle" | "themefont"
                | "tintandshade" | "themecolor" | "nameascii" | "namecomplexscript" | "namefareast"
                | "nameother" | "strike" | "caps" | "allcaps" | "smallcaps" | "kerning" | "spacing"
                | "baselineoffset" | "outlinefont" | "shadow",
            )
            | (
                Part::Paragraph,
                "firstlineindent"
                | "leftindent"
                | "rightindent"
                | "spaceafter"
                | "spacebefore"
                | "spacewithin"
                | "linerulewithin"
                | "linerulebefore"
                | "lineruleafter"
                | "indentlevel"
                | "textdirection"
                | "baselinealignment"
                | "wordwrap"
                | "hangingpunctuation"
                | "fareastlinebreaklevel",
            )
            | (
                Part::Line,
                "style"
                | "transparency"
                | "insetpen"
                | "beginarrowheadlength"
                | "beginarrowheadwidth"
                | "endarrowheadlength"
                | "endarrowheadwidth"
                | "pattern",
            )
            | (Part::Fill, "rotatewithobject" | "gradientangle" | "texturetile" | "pattern") => {
                self.excel.note(LEFT_OUT);
                return Ok(());
            }
            _ => return no_member(),
        };
        self.part_look(thing, look.0, look.1)
    }

    /// Gives a shape one of the looks from the list of Excel: six rows, each with the dark color of
    /// the text and the six accents. Shades and shadows of the last rows are left out.
    pub(super) fn shape_style_put(&mut self, at: usize, style: i32) -> Res<()> {
        let Some(style) = usize::try_from(style - 1).ok().filter(|s| *s < 42) else {
            return Err(Fault::new(5));
        };
        let theme = &self.excel.book.model.theme.colors;
        let (paper, ink) = (theme[0], theme[1]);
        let own = match style % 7 {
            0 => ink,
            accent => theme[3 + accent],
        };
        let (fill, line, text) = match style / 7 {
            0 => (paper, own, ink),
            1 => (own, tint(own, -0.5), paper),
            2 => (own, paper, paper),
            3 => (tint(own, 0.6), own, ink),
            _ => (own, own, paper),
        };
        for (key, color) in [("fill", fill), ("line", line), ("color", text)] {
            self.change_shape(at, key, to_hex(color).into())?;
        }
        Ok(())
    }

    /// The color of a fill, a line, or a text, in one of the ways that Excel has for it.
    fn shape_color_put(&mut self, thing: &Thing, part: Part, name: &str, value: &Value) -> Res<()> {
        let key = match part {
            Part::FillColor => "fill",
            Part::LineColor => "line",
            _ => "color",
        };
        let color = match name {
            "" | "rgb" => color_text(value)?,
            "schemecolor" => {
                // These numbers count through the same colors as ColorIndex, from another start.
                let number = to_long(value)?;
                let index = if number >= 8 { number - 7 } else { number + 1 };
                indexed(index)?
            }
            "objectthemecolor" => {
                let at = usize::try_from(to_long(value)? - 1).ok();
                let place = at.and_then(|i| THEME.get(i));
                let place = place.ok_or_else(|| Fault::new(5))?;
                to_hex(self.excel.book.model.theme.colors[*place])
            }
            "tintandshade" | "brightness" => {
                let amount = to_double(value)?;
                if amount == 0.0 {
                    return Ok(());
                }
                let now = self.shape_part_get(thing, &part, "rgb", &Args::default())?;
                let now = hex(&color_text(&now)?).unwrap_or_default();
                to_hex(tint(now, amount))
            }
            _ => return no_member(),
        };
        self.part_look(thing, key, color.into())
    }
}

/// A color for something that has to have one.
fn solid(color: String) -> Json {
    match color.as_str() {
        "none" => "#000000".into(),
        _ => color.into(),
    }
}
