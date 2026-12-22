//! Fills with a pattern or with colors that run into each other, and the colors of the theme.

use serde_json::{Map, Value as Json, json};

use super::super::convert::{to_double, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::looks::indexed;
use super::{Range, Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{Area, CellFill};
use crate::sheets::styles::{hex, tint, to_hex};

const LINEAR: i32 = 4000;
const RECTANGULAR: i32 = 4001;
const MAX_STOPS: usize = 10;

/// The patterns by their number in Excel.
const PATTERNS: [(i32, &str); 17] = [
    (-4124, "gray125"),
    (-4125, "mediumGray"),
    (-4126, "darkGray"),
    (17, "gray125"),
    (18, "gray0625"),
    (-4128, "darkHorizontal"),
    (-4166, "darkVertical"),
    (-4121, "darkDown"),
    (-4162, "darkUp"),
    (9, "darkGrid"),
    (10, "darkTrellis"),
    (11, "lightHorizontal"),
    (12, "lightVertical"),
    (13, "lightDown"),
    (14, "lightUp"),
    (15, "lightGrid"),
    (16, "lightTrellis"),
];

/// The colors of the theme by their number in the list of a theme.
const SCHEME: [usize; 12] = [1, 0, 3, 2, 4, 5, 6, 7, 8, 9, 10, 11];

/// The fill that a macro puts together part by part.
#[derive(Debug, Clone, Default)]
pub struct OpenFill {
    sheet: u32,
    areas: Vec<Area>,
    pattern: Option<&'static str>,
    /// The color of the lines or dots, and the one behind them.
    lines: Option<String>,
    back: Option<String>,
    is_gradient: bool,
    angle: f64,
    stops: Vec<(f64, [u8; 3])>,
}

impl OpenFill {
    /// The keys of the "format" operation for what is known so far, or none while colors are
    /// missing.
    fn look(&self) -> Option<Map<String, Json>> {
        let look = if self.is_gradient {
            if self.stops.len() < 2 {
                return None;
            }
            let mut stops = self.stops.clone();
            stops.sort_by(|a, b| a.0.total_cmp(&b.0));
            let colors: Vec<String> = stops.iter().map(|s| to_hex(s.1)).collect();
            json!({"gradient": {"angle": self.angle, "colors": colors}})
        } else {
            let mut look = json!({"pattern": self.pattern?});
            look["pattern_color"] = self.lines.as_deref().unwrap_or("#000000").into();
            if let Some(back) = &self.back {
                look["fill"] = back.as_str().into();
            }
            look
        };
        match look {
            Json::Object(look) => Some(look),
            _ => None,
        }
    }
}

impl Machine<'_> {
    /// The unfinished fill of a range, unless the macro went on to other cells.
    fn open_fill(&mut self, range: &Range) -> Res<Option<OpenFill>> {
        let areas = range.all()?;
        let open = self.excel.open_fill.as_ref();
        Ok(open
            .filter(|o| o.sheet == range.sheet && o.areas == areas)
            .cloned())
    }

    fn keep_fill(&mut self, range: &Range, open: OpenFill) -> Res<()> {
        if let Some(look) = open.look() {
            for area in range.all()? {
                self.charge_steps(area.cells().min(200_000) as usize / 8)?;
                self.excel.book.look(range.sheet, area, look.clone())?;
            }
        }
        self.excel.open_fill = Some(open);
        Ok(())
    }

    /// Takes over what a member of Interior says about a pattern or a gradient. False when it is
    /// about a plain color.
    pub(super) fn pattern_put(&mut self, range: &Range, name: &str, value: &Value) -> Res<bool> {
        let open = self.open_fill(range)?;
        if name == "pattern" {
            let number = to_long(value)?;
            let pattern = PATTERNS.iter().find(|p| p.0 == number).map(|p| p.1);
            let is_gradient = matches!(number, LINEAR | RECTANGULAR);
            if number == RECTANGULAR {
                self.excel.note(
                    "Colors that spread from the middle of cells run from side to side instead.",
                );
            }
            if pattern.is_none() && !is_gradient {
                self.excel.open_fill = None;
                return match number {
                    -4142 | 1 | -4105 => Ok(false),
                    _ => Err(Fault::new(5)),
                };
            }
            // The color of the cells so far stays behind the lines.
            let old = self.interior_get(range, "color")?;
            let has_fill = !matches!(self.interior_get(range, "colorindex")?, Value::Long(-4142));
            let back = match old {
                Value::Long(_) if has_fill => Some(color_text(&old)?),
                _ => None,
            };
            let open = OpenFill {
                sheet: range.sheet,
                areas: range.all()?,
                pattern,
                back,
                is_gradient,
                ..OpenFill::default()
            };
            self.keep_fill(range, open)?;
            return Ok(true);
        }
        let Some(mut open) = open else {
            // Without a pattern the color of its lines has no effect.
            return Ok(name.starts_with("pattern"));
        };
        let part = match name.strip_prefix("pattern") {
            Some(name) => (&mut open.lines, name),
            None => (&mut open.back, name),
        };
        let color = match part.1 {
            "color" => color_text(value)?,
            "colorindex" => indexed(to_long(value)?)?,
            "themecolor" => self.theme_color(value)?,
            "tintandshade" => {
                let amount = to_double(value)?;
                match part.0.as_deref().and_then(hex) {
                    Some(color) if amount != 0.0 => to_hex(tint(color, amount)),
                    _ => return Ok(true),
                }
            }
            _ => return Ok(false),
        };
        *part.0 = Some(color).filter(|c| c != "none");
        self.keep_fill(range, open)?;
        Ok(true)
    }

    pub(super) fn has_gradient(&mut self, range: &Range) -> Res<bool> {
        let is_open = self.open_fill(range)?.is_some_and(|o| o.is_gradient);
        Ok(is_open || self.gradient_of(range)?.is_some())
    }

    fn gradient_of(&mut self, range: &Range) -> Res<Option<OpenFill>> {
        if let Some(open) = self.open_fill(range)?.filter(|o| o.is_gradient) {
            return Ok(Some(open));
        }
        let areas = range.all()?;
        let first = range.first()?;
        let style = self
            .excel
            .book
            .sheet(range.sheet)?
            .style_at(first.top, first.left);
        let Some(CellFill::Gradient(angle, stops)) = &self.excel.book.model.style(style).fill
        else {
            return Ok(None);
        };
        Ok(Some(OpenFill {
            sheet: range.sheet,
            areas,
            is_gradient: true,
            angle: f64::from(*angle),
            stops: stops.iter().map(|s| (f64::from(s.0), s.1)).collect(),
            ..OpenFill::default()
        }))
    }

    fn known_gradient(&mut self, range: &Range) -> Res<OpenFill> {
        let found = self.gradient_of(range)?;
        found.ok_or_else(|| {
            Fault::excel("The cells have no gradient. Set Interior.Pattern to xlPatternLinearGradient first.")
        })
    }

    pub(super) fn gradient_get(&mut self, range: &Range, name: &str) -> Res {
        let open = self.known_gradient(range)?;
        match name {
            "degree" => Ok(open.angle.into()),
            "colorstops" => object(Thing::Feature(Feature::Stops(range.clone()))),
            _ => no_member(),
        }
    }

    pub(super) fn gradient_put(&mut self, range: &Range, name: &str, value: &Value) -> Res<()> {
        let mut open = self.known_gradient(range)?;
        match name {
            "degree" => {
                open.angle = self.number(value)?.rem_euclid(360.0);
                self.keep_fill(range, open)
            }
            // The place that a spreading gradient starts from.
            "rectangleleft" | "rectangleright" | "rectangletop" | "rectanglebottom" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn stops_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let mut open = self.known_gradient(range)?;
        let stop = |at: usize| object(Thing::Feature(Feature::Stop(range.clone(), at)));
        match name {
            "count" => Ok(open.stops.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 1)? - 1).ok();
                let at = at.filter(|i| *i < open.stops.len());
                stop(at.ok_or_else(|| Fault::new(9))?)
            }
            "clear" => {
                open.stops.clear();
                self.keep_fill(range, open)?;
                Ok(Value::Empty)
            }
            "add" => {
                let [position] = args.bind(["position"])?;
                let position = self.number(&position)?;
                if !(0.0..=1.0).contains(&position) || open.stops.len() >= MAX_STOPS {
                    return Err(Fault::excel(format!(
                        "A gradient has up to {MAX_STOPS} colors at places from 0 to 1."
                    )));
                }
                open.stops.push((position, [255; 3]));
                let at = open.stops.len() - 1;
                self.keep_fill(range, open)?;
                stop(at)
            }
            _ => no_member(),
        }
    }

    pub(super) fn stop_get(&mut self, range: &Range, at: usize, name: &str) -> Res {
        let mut open = self.known_gradient(range)?;
        let Some((place, color)) = open.stops.get(at).copied() else {
            return Err(Fault::with(424, "The color was deleted."));
        };
        match name {
            "color" => Ok(color_number(color)),
            "position" => Ok(place.into()),
            "tintandshade" => Ok(Value::Double(0.0)),
            "delete" => {
                open.stops.remove(at);
                self.keep_fill(range, open)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn stop_put(
        &mut self,
        range: &Range,
        at: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let mut open = self.known_gradient(range)?;
        let value = self.plain(value)?;
        let Some(stop) = open.stops.get_mut(at) else {
            return Err(Fault::with(424, "The color was deleted."));
        };
        let color = match name {
            "color" => color_text(&value)?,
            "themecolor" => self.theme_color(&value)?,
            "tintandshade" => to_hex(tint(stop.1, to_double(&value)?)),
            "position" => {
                stop.0 = to_double(&value)?.clamp(0.0, 1.0);
                return self.keep_fill(range, open);
            }
            _ => return no_member(),
        };
        stop.1 = hex(&color).unwrap_or_default();
        self.keep_fill(range, open)
    }

    /// Workbook.Theme and its colors.
    pub(super) fn theme_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "themecolorscheme" => object(Thing::Feature(Feature::Theme)),
            "count" => Ok(SCHEME.len().into()),
            "" | "item" | "colors" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 1)? - 1).ok();
                let place = at.and_then(|i| SCHEME.get(i));
                let place = *place.ok_or_else(|| Fault::new(9))?;
                object(Thing::Feature(Feature::ThemeColor(place)))
            }
            "load" | "save" => self.refuse(&format!("use other files (ThemeColorScheme.{name})")),
            _ => no_member(),
        }
    }

    pub(super) fn theme_color_get(&mut self, at: usize, name: &str) -> Res {
        match name {
            "" | "rgb" => Ok(color_number(self.excel.book.model.theme.colors[at])),
            _ => no_member(),
        }
    }
}
