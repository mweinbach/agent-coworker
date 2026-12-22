//! Shapes, text boxes, lines, and pictures on a sheet, and the lists of them.
//!
//! What a macro does to one shape after the other becomes one operation, so the file is not read
//! again for every color that is set.

use std::rc::Rc;

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::charts::{cell_at, left_of, place_of, top_of};
use super::features::Feature;
use super::shape_looks::Part;
use super::{SheetKind, Thing, no_member, object};
use crate::sheets::edit::full_name;
use crate::sheets::model::{Area, Drawing, DrawingKind, MAX_COLS, MAX_ROWS, Placement, Shape};

/// Shapes that a macro may know.
const MAX_SHAPES: usize = 5_000;
const LEFT_OUT: &str = "Some looks of shapes, such as shadows, were left out.";

/// The outlines by their number in Excel, which starts at 1.
const OUTLINES: [&str; 108] = [
    "rect",
    "parallelogram",
    "trapezoid",
    "diamond",
    "roundRect",
    "octagon",
    "triangle",
    "rtTriangle",
    "ellipse",
    "hexagon",
    "plus",
    "pentagon",
    "can",
    "cube",
    "bevel",
    "foldedCorner",
    "smileyFace",
    "donut",
    "noSmoking",
    "blockArc",
    "heart",
    "lightningBolt",
    "sun",
    "moon",
    "arc",
    "bracketPair",
    "bracePair",
    "plaque",
    "leftBracket",
    "rightBracket",
    "leftBrace",
    "rightBrace",
    "rightArrow",
    "leftArrow",
    "upArrow",
    "downArrow",
    "leftRightArrow",
    "upDownArrow",
    "quadArrow",
    "leftRightUpArrow",
    "bentArrow",
    "uturnArrow",
    "leftUpArrow",
    "bentUpArrow",
    "curvedRightArrow",
    "curvedLeftArrow",
    "curvedUpArrow",
    "curvedDownArrow",
    "stripedRightArrow",
    "notchedRightArrow",
    "homePlate",
    "chevron",
    "rightArrowCallout",
    "leftArrowCallout",
    "upArrowCallout",
    "downArrowCallout",
    "leftRightArrowCallout",
    "upDownArrowCallout",
    "quadArrowCallout",
    "circularArrow",
    "flowChartProcess",
    "flowChartAlternateProcess",
    "flowChartDecision",
    "flowChartInputOutput",
    "flowChartPredefinedProcess",
    "flowChartInternalStorage",
    "flowChartDocument",
    "flowChartMultidocument",
    "flowChartTerminator",
    "flowChartPreparation",
    "flowChartManualInput",
    "flowChartManualOperation",
    "flowChartConnector",
    "flowChartOffpageConnector",
    "flowChartPunchedCard",
    "flowChartPunchedTape",
    "flowChartSummingJunction",
    "flowChartOr",
    "flowChartCollate",
    "flowChartSort",
    "flowChartExtract",
    "flowChartMerge",
    "flowChartOnlineStorage",
    "flowChartDelay",
    "flowChartMagneticTape",
    "flowChartMagneticDisk",
    "flowChartMagneticDrum",
    "flowChartDisplay",
    "irregularSeal1",
    "irregularSeal2",
    "star4",
    "star5",
    "star8",
    "star16",
    "star24",
    "star32",
    "ribbon2",
    "ribbon",
    "ellipseRibbon2",
    "ellipseRibbon",
    "verticalScroll",
    "horizontalScroll",
    "wave",
    "doubleWave",
    "wedgeRectCallout",
    "wedgeRoundRectCallout",
    "wedgeEllipseCallout",
    "cloudCallout",
];

/// The old lists of a sheet that have one kind of shape each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    All,
    Buttons,
    Boxes,
    Pictures,
    Lines,
    Rectangles,
    Ovals,
}

impl Drawn {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "drawingobjects" => Self::All,
            "buttons" => Self::Buttons,
            "textboxes" => Self::Boxes,
            "pictures" => Self::Pictures,
            "lines" => Self::Lines,
            "rectangles" => Self::Rectangles,
            "ovals" => Self::Ovals,
            _ => return None,
        })
    }

    pub fn type_name(self) -> &'static str {
        match self {
            Self::All => "DrawingObjects",
            Self::Buttons => "Buttons",
            Self::Boxes => "TextBoxes",
            Self::Pictures => "Pictures",
            Self::Lines => "Lines",
            Self::Rectangles => "Rectangles",
            Self::Ovals => "Ovals",
        }
    }

    fn fits(self, drawing: &Drawing) -> bool {
        let shape = match &drawing.kind {
            DrawingKind::Shape(shape) => Some(&**shape),
            _ => None,
        };
        let has = |fits: &dyn Fn(&Shape) -> bool| shape.is_some_and(fits);
        match self {
            Self::All => true,
            // A button in the file is a shape like others, so its name has to tell.
            Self::Buttons => shape.is_some() && drawing.name.starts_with("Button"),
            Self::Boxes => has(&|s| s.is_text_box),
            Self::Pictures => matches!(drawing.kind, DrawingKind::Picture { .. }),
            Self::Lines => has(&|s| s.is_line),
            Self::Rectangles => has(&|s| s.outline == "rect" && !s.is_text_box),
            Self::Ovals => has(&|s| s.outline == "ellipse"),
        }
    }
}

/// A shape that the macro has in a variable.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub sheet: u32,
    pub name: String,
    /// Which one it is of those with the same name, counted from 1.
    pub nth: usize,
    is_deleted: bool,
}

/// The shape that is being changed, whose operation can still take more.
pub struct Open {
    shape: usize,
    at: usize,
    is_new: bool,
    /// Left, top, width, and height, once the macro set one of them.
    place: Option<[f64; 4]>,
}

#[derive(Default)]
pub struct Shapes {
    pub known: Vec<Known>,
    pub open: Option<Open>,
    /// Those that are selected in place of cells.
    pub chosen: Option<Rc<[Thing]>>,
    /// The one that was copied.
    pub copied: Option<usize>,
}

fn feature(feature: Feature) -> Res {
    object(Thing::Feature(feature))
}

pub(super) fn part(shape: Thing, part: Part) -> Res {
    feature(Feature::ShapePart(Box::new(shape), part))
}

fn outline_of(number: i32) -> Res<&'static str> {
    let at = usize::try_from(number - 1).ok();
    let found = at.and_then(|i| OUTLINES.get(i)).copied();
    let found = found.or(match number {
        109..=138 => Some("borderCallout1"),
        139 => Some("wedgeRoundRectCallout"),
        179 => Some("cloud"),
        _ => None,
    });
    found.ok_or_else(|| Fault::excel("This type of shape cannot be made here."))
}

/// The words that Excel names a new shape with.
fn usual_name(outline: &str) -> String {
    let known = match outline {
        "rect" => "Rectangle",
        "roundRect" => "Rounded Rectangle",
        "ellipse" => "Oval",
        "text_box" => "TextBox",
        "line" | "straightConnector1" => "Straight Connector",
        "elbow" => "Elbow Connector",
        "curve" => "Curved Connector",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let mut name = String::new();
    for c in outline.trim_start_matches("flowChart").chars() {
        if name.is_empty() {
            name.extend(c.to_uppercase());
            continue;
        }
        if c.is_uppercase() {
            name.push(' ');
        }
        name.push(c);
    }
    name
}

impl Machine<'_> {
    /// The place of a shape in the list of those that the macro knows.
    fn know_shape(&mut self, sheet: u32, name: &str, nth: usize) -> Res<usize> {
        let known = &mut self.excel.shapes.known;
        let own = |k: &Known| (k.sheet, &*k.name, k.nth, k.is_deleted) == (sheet, name, nth, false);
        if let Some(at) = known.iter().position(own) {
            return Ok(at);
        }
        if known.len() >= MAX_SHAPES {
            return Err(Fault::limit("The macro uses too many shapes."));
        }
        known.push(Known {
            sheet,
            name: name.to_owned(),
            nth,
            is_deleted: false,
        });
        Ok(known.len() - 1)
    }

    fn known_shape(&self, at: usize) -> Res<Known> {
        let known = self.excel.shapes.known.get(at).cloned();
        let known = known.filter(|k| !k.is_deleted);
        known.ok_or_else(|| Fault::with(424, "The shape was deleted."))
    }

    /// The shape as it is now, after everything that the macro did to it.
    pub(super) fn drawing_of(&mut self, at: usize) -> Res<Drawing> {
        self.excel.book.refresh()?;
        let known = self.known_shape(at)?;
        let sheet = self.excel.book.sheet(known.sheet)?;
        let all = sheet.drawings.iter().chain(&sheet.hidden_drawings);
        let found = all.filter(|d| d.name == known.name).nth(known.nth - 1);
        found
            .cloned()
            .ok_or_else(|| Fault::with(424, "The shape was deleted."))
    }

    /// Everything on a sheet from back to front. Charts are objects of their own kind.
    fn shapes_on(&mut self, sheet: u32) -> Res<Vec<(String, Thing, Option<Drawing>)>> {
        // Charts of the macro are in the file as well, but the macro knows them as its own.
        let charts = self.drawings_on(sheet, true)?;
        self.excel.book.refresh()?;
        let model = self.excel.book.sheet(sheet)?;
        let all = model.drawings.iter().chain(&model.hidden_drawings);
        let all: Vec<Drawing> = all.cloned().collect();
        self.charge_steps(all.len())?;
        let mut charts = charts.into_iter();
        let mut seen = std::collections::HashMap::new();
        let mut out = Vec::new();
        for drawing in all {
            let nth = seen.entry(drawing.name.clone()).or_insert(0);
            *nth += 1;
            if matches!(drawing.kind, DrawingKind::Chart(_)) {
                out.extend(charts.next().map(|(name, chart)| (name, chart, None)));
                continue;
            }
            let at = self.know_shape(sheet, &drawing.name, *nth)?;
            let shape = Thing::Feature(Feature::Shape(at));
            out.push((drawing.name.clone(), shape, Some(drawing)));
        }
        out.extend(charts.map(|(name, chart)| (name, chart, None)));
        Ok(out)
    }

    pub(super) fn drawn_on(&mut self, sheet: u32, kind: Drawn) -> Res<Vec<Thing>> {
        let all = self.shapes_on(sheet)?.into_iter();
        let fits = all.filter(|(_, _, drawing)| match drawing {
            Some(drawing) => kind.fits(drawing),
            None => kind == Drawn::All,
        });
        Ok(fits.map(|(_, shape, _)| shape).collect())
    }

    /// The shape that a macro names by its place or its name.
    fn find_shape(&mut self, sheet: u32, index: &Value, among: Option<Drawn>) -> Res<Thing> {
        let index = self.plain(index.clone())?;
        let all = self.shapes_on(sheet)?;
        let mut fits = all.iter().filter(|(_, _, drawing)| match (among, drawing) {
            (None, _) => true,
            (Some(kind), Some(drawing)) => kind.fits(drawing),
            (Some(kind), None) => kind == Drawn::All,
        });
        let found = match &index {
            Value::Text(text) => fits.find(|s| s.0.eq_ignore_ascii_case(text)),
            index => usize::try_from(to_long(index)? - 1)
                .ok()
                .and_then(|i| fits.nth(i)),
        };
        if let Some(found) = found {
            return Ok(found.1.clone());
        }
        let shown = to_text(&index)?;
        // Excel has another number for this error with a name.
        let number = if matches!(index, Value::Text(_)) {
            -2_147_024_809
        } else {
            9
        };
        Err(Fault::with(
            number,
            format!("There is no shape \"{}\" on the sheet.", &*shown),
        ))
    }

    /// Shapes and their members. Members that make charts are in the module for charts.
    pub(super) fn shapes_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.shapes_on(sheet)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                self.find_shape(sheet, &index, None)
                    .map(super::Object::excel)
            }
            "range" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let names = match &index {
                    Value::Array(names) => names.values().to_vec(),
                    _ => vec![index],
                };
                let mut found = Vec::new();
                for name in &names {
                    found.push(self.find_shape(sheet, name, None)?);
                }
                feature(Feature::Shapes(found.into()))
            }
            "selectall" => {
                let all = self.shapes_on(sheet)?;
                self.excel.shapes.chosen = Some(all.into_iter().map(|s| s.1).collect());
                Ok(Value::Empty)
            }
            "addshape" => {
                let [kind, place @ ..] = args.bind(["type", "left", "top", "width", "height"])?;
                let outline = outline_of(self.long(&kind, 1)?)?;
                self.add_shape(sheet, outline, &place)
            }
            "addtextbox" | "addlabel" => {
                let [_, place @ ..] =
                    args.bind(["orientation", "left", "top", "width", "height"])?;
                let shape = self.add_shape(sheet, "text_box", &place)?;
                if name == "addlabel" {
                    let Some(at) = self.excel.shapes.open.as_ref().map(|o| o.shape) else {
                        return Ok(shape);
                    };
                    self.change_shape(at, "fill", "none".into())?;
                    self.change_shape(at, "line", "none".into())?;
                }
                Ok(shape)
            }
            "addline" | "addconnector" => {
                let (kind, ends) = if name == "addline" {
                    let ends = args.bind(["beginx", "beginy", "endx", "endy"])?;
                    (1, ends)
                } else {
                    let [kind, ends @ ..] =
                        args.bind(["type", "beginx", "beginy", "endx", "endy"])?;
                    (self.long(&kind, 1)?, ends)
                };
                let kind = match kind {
                    2 => "elbow",
                    3 => "curve",
                    _ => "line",
                };
                self.add_line(sheet, kind, &ends)
            }
            "addtexteffect" => {
                let [_, text, font, size, bold, italic, left, top] = args.bind([
                    "presettexteffect",
                    "text",
                    "fontname",
                    "fontsize",
                    "fontbold",
                    "fontitalic",
                    "left",
                    "top",
                ])?;
                let text = self.text(&text)?;
                let points = self.number(&size)?.clamp(1.0, 400.0);
                let widest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1);
                let width = (widest as f64 * points * 0.6 + 16.0).into();
                let height = (text.lines().count().max(1) as f64 * points * 1.3 + 8.0).into();
                self.excel
                    .note("Decorated text was added as a plain text box.");
                let shape = self.add_shape(sheet, "text_box", &[left, top, width, height])?;
                let Some(at) = self.excel.shapes.open.as_ref().map(|o| o.shape) else {
                    return Ok(shape);
                };
                let looks = [
                    ("text", Json::from(text)),
                    ("font", self.text(&font)?.into()),
                    ("size", points.into()),
                    ("bold", self.truth(&bold, false)?.into()),
                    ("italic", self.truth(&italic, false)?.into()),
                    ("fill", "none".into()),
                    ("line", "none".into()),
                ];
                for (key, value) in looks {
                    self.change_shape(at, key, value)?;
                }
                Ok(shape)
            }
            "addformcontrol" => {
                let [kind, place @ ..] = args.bind(["type", "left", "top", "width", "height"])?;
                match self.long(&kind, 0)? {
                    0 => self.add_shape(sheet, "button", &place),
                    5 => self.add_shape(sheet, "text_box", &place),
                    _ => Err(Fault::with(
                        438,
                        "Of the form controls, macros can only add buttons here.",
                    )),
                }
            }
            "addpicture" | "addpicture2" | "addoleobject" | "addmediaobject"
            | "addmediaobject2" | "add3dmodel" => {
                self.refuse(&format!("use other files (Shapes.{name})"))
            }
            "adddiagram" | "addsmartart" | "buildfreeform" | "addcurve" | "addpolyline"
            | "addcallout" | "addcanvas" => Err(Fault::with(
                438,
                "Macros cannot draw this kind of shape here. Use Shapes.AddShape.",
            )),
            _ => self.drawings_get(sheet, false, name, args),
        }
    }

    /// DrawingObjects, Buttons, TextBoxes, and the like.
    pub(super) fn drawn_get(&mut self, sheet: u32, kind: Drawn, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.drawn_on(sheet, kind)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                self.find_shape(sheet, &index, Some(kind))
                    .map(super::Object::excel)
            }
            "add" => {
                let outline = match kind {
                    Drawn::Buttons => "button",
                    Drawn::Boxes => "text_box",
                    Drawn::Rectangles => "rect",
                    Drawn::Ovals => "ellipse",
                    Drawn::Lines => {
                        let ends = args.bind(["x1", "y1", "x2", "y2"])?;
                        return self.add_line(sheet, "line", &ends);
                    }
                    Drawn::Pictures => return self.refuse("use other files (Pictures.Add)"),
                    Drawn::All => return no_member(),
                };
                let place = args.bind(["left", "top", "width", "height"])?;
                self.add_shape(sheet, outline, &place)
            }
            "insert" if kind == Drawn::Pictures => self.refuse("use other files (Pictures.Insert)"),
            "parent" => object(Thing::Sheet(sheet)),
            _ => {
                let shapes = self.drawn_on(sheet, kind)?;
                self.shape_range_get(&shapes, name, args)
            }
        }
    }

    fn free_shape_name(&mut self, sheet: u32, outline: &str) -> Res<String> {
        let all = self.shapes_on(sheet)?;
        let base = usual_name(outline);
        let mut number = all.len() + 1;
        loop {
            let name = format!("{base} {number}");
            if !all.iter().any(|s| s.0.eq_ignore_ascii_case(&name)) {
                return Ok(name);
            }
            number += 1;
        }
    }

    fn add_shape(&mut self, sheet: u32, outline: &str, place: &[Value; 4]) -> Res {
        let mut points = [0.0, 0.0, 72.0, 72.0];
        for (point, value) in points.iter_mut().zip(place) {
            if !value.is_missing() {
                *point = self.points(value)?;
            }
        }
        self.new_shape(sheet, outline, points, [false; 2])
    }

    /// A line goes from one corner of its box to the other, which can be any of the four.
    fn add_line(&mut self, sheet: u32, kind: &str, ends: &[Value; 4]) -> Res {
        let mut at = [0.0; 4];
        for (point, value) in at.iter_mut().zip(ends) {
            *point = self.points(value)?;
        }
        let [x1, y1, x2, y2] = at;
        let place = [x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs()];
        self.new_shape(sheet, kind, place, [x2 < x1, y2 < y1])
    }

    fn new_shape(&mut self, sheet: u32, kind: &str, place: [f64; 4], flips: [bool; 2]) -> Res {
        self.excel.book.guard_part(sheet, "objects")?;
        let name = self.free_shape_name(sheet, kind)?;
        let model = self.excel.book.sheet(sheet)?;
        let mut op = json!({"op": "add_shape", "sheet": model.name, "type": kind, "name": name});
        set_place(&mut op, model, place);
        for (key, is_on) in ["flip_horizontal", "flip_vertical"].into_iter().zip(flips) {
            if is_on {
                op[key] = true.into();
            }
        }
        let at = self.excel.book.note(op);
        let shape = self.know_shape(sheet, &name, 1)?;
        self.excel.shapes.open = Some(Open {
            shape,
            at,
            is_new: true,
            place: Some(place),
        });
        feature(Feature::Shape(shape))
    }

    /// Changes one thing about a shape, with a key of the "change_shape" operation.
    pub(super) fn change_shape(&mut self, at: usize, key: &str, value: Json) -> Res<()> {
        self.change_shape_with(at, None, |op, _| op[key] = value)
    }

    fn change_shape_with(
        &mut self,
        at: usize,
        place: Option<[f64; 4]>,
        change: impl FnOnce(&mut Json, bool),
    ) -> Res<()> {
        let known = self.known_shape(at)?;
        self.excel.book.guard_part(known.sheet, "objects")?;
        let last = self.excel.book.last_logged();
        let open = self.excel.shapes.open.take();
        if let Some(mut open) = open.filter(|o| o.shape == at && Some(o.at) == last) {
            open.place = place.or(open.place);
            let (log, is_new) = (open.at, open.is_new);
            self.excel.shapes.open = Some(open);
            return self.excel.book.revise(log, |op| change(op, is_new));
        }
        let sheet = &self.excel.book.sheet(known.sheet)?.name;
        let mut op = json!({"op": "change_shape", "sheet": sheet, "name": known.name});
        if known.nth > 1 {
            op["nth"] = known.nth.into();
        }
        change(&mut op, false);
        let log = self.excel.book.note(op);
        self.excel.shapes.open = Some(Open {
            shape: at,
            at: log,
            is_new: false,
            place,
        });
        Ok(())
    }

    /// Left, top, width, and height of a shape in points.
    fn shape_place(&mut self, at: usize) -> Res<[f64; 4]> {
        let last = self.excel.book.last_logged();
        let open = self.excel.shapes.open.as_ref();
        let open = open.filter(|o| o.shape == at && Some(o.at) == last);
        if let Some(place) = open.and_then(|o| o.place) {
            return Ok(place);
        }
        let drawing = self.drawing_of(at)?;
        let sheet = self.known_shape(at)?.sheet;
        Ok(place_of(self.excel.book.sheet(sheet)?, &drawing))
    }

    fn move_shape(&mut self, at: usize, place: [f64; 4]) -> Res<()> {
        let sheet = self.known_shape(at)?.sheet;
        let model = self.excel.book.sheet(sheet)?;
        let mut spot = json!({});
        set_place(&mut spot, model, place);
        self.change_shape_with(at, Some(place), |op, _| {
            for key in ["at", "dx", "dy", "width", "height"] {
                op[key] = spot[key].take();
            }
        })
    }

    /// Does something after which shapes of the same name can have another order, and finds them
    /// again by where they are.
    fn rearrange(&mut self, at: usize, key: &str, value: Json, new_name: Option<&str>) -> Res<()> {
        let known = self.known_shape(at)?;
        let names = [
            known.name.clone(),
            new_name.unwrap_or(&known.name).to_owned(),
        ];
        let is_like =
            |k: &Known| k.sheet == known.sheet && !k.is_deleted && names.contains(&k.name);
        let same: Vec<usize> = (0..self.excel.shapes.known.len())
            .filter(|i| is_like(&self.excel.shapes.known[*i]))
            .collect();
        let mut before = Vec::new();
        for i in same.into_iter().filter(|i| *i != at) {
            // One that is gone has nothing to be found by.
            if let Ok(drawing) = self.drawing_of(i) {
                before.push((i, drawing));
            }
        }
        let own = match before.is_empty() {
            true => None,
            false => Some(self.drawing_of(at)?),
        };
        self.change_shape_with(at, None, |op, is_new| {
            let key = if is_new && key == "new_name" {
                "name"
            } else {
                key
            };
            op[key] = value;
        })?;
        if let Some(name) = new_name {
            self.excel.shapes.known[at].name = name.to_owned();
            self.excel.shapes.known[at].nth = 1;
        }
        let Some(own) = own else { return Ok(()) };
        self.excel.book.refresh()?;
        before.push((at, own));
        let sheet = self.excel.book.sheet(known.sheet)?;
        let mut taken = Vec::new();
        for (i, old) in before {
            let name = self.excel.shapes.known[i].name.clone();
            let all = sheet.drawings.iter().chain(&sheet.hidden_drawings);
            let mut like = all.filter(|d| d.name == name).enumerate();
            let nth = like
                .find(|(nth, d)| d.anchor == old.anchor && !taken.contains(&(name.clone(), *nth)));
            if let Some((nth, _)) = nth {
                taken.push((name, nth));
                self.excel.shapes.known[i].nth = nth + 1;
            }
        }
        Ok(())
    }

    fn delete_shape(&mut self, at: usize) -> Res<()> {
        let known = self.known_shape(at)?;
        self.excel.book.guard_part(known.sheet, "objects")?;
        let last = self.excel.book.last_logged();
        let open = self.excel.shapes.open.take();
        match open.filter(|o| o.shape == at && Some(o.at) == last && o.is_new) {
            // Nobody has seen it yet.
            Some(open) => self.excel.book.revise(open.at, |op| *op = Json::Null)?,
            None => {
                let sheet = &self.excel.book.sheet(known.sheet)?.name;
                let op = json!({"op": "delete_drawing", "sheet": sheet, "name": known.name, "nth": known.nth});
                self.excel.book.apply(op)?;
                self.settle_charts(known.sheet)?;
            }
        }
        for other in &mut self.excel.shapes.known {
            if other.sheet == known.sheet && other.name == known.name && other.nth > known.nth {
                other.nth -= 1;
            }
        }
        self.excel.shapes.known[at].is_deleted = true;
        self.excel.shapes.chosen = None;
        Ok(())
    }

    /// Puts another copy of a shape on a sheet, beside the original or at the chosen cells.
    fn copy_shape(&mut self, at: usize, to: Option<(u32, Area)>) -> Res {
        self.excel.book.refresh()?;
        let known = self.known_shape(at)?;
        let target = to.map_or(known.sheet, |t| t.0);
        self.excel.book.guard_part(target, "objects")?;
        let drawing = self.drawing_of(at)?;
        let name = self.free_shape_name(
            target,
            known
                .name
                .trim_end_matches(|c: char| c.is_ascii_digit() || c == ' '),
        )?;
        let on = self.excel.book.sheet(known.sheet)?.name.clone();
        let mut op =
            json!({"op": "copy_drawing", "sheet": on, "name": known.name, "nth": known.nth});
        if let Some((sheet, cell)) = to {
            op["to"] = self
                .excel
                .book
                .name(sheet, Area::cell(cell.top, cell.left))?
                .into();
        }
        let before = self.excel.book.sheet(target)?.drawings.len();
        self.excel.book.apply(op)?;
        // The copy is in front of the others and may have the name of the original.
        let model = self.excel.book.sheet(target)?;
        let new = model
            .drawings
            .last()
            .filter(|_| model.drawings.len() > before);
        let new = match new {
            Some(new) => new.name.clone(),
            None => drawing.name,
        };
        let count = model.drawings.iter().filter(|d| d.name == new).count();
        let shape = self.know_shape(target, &new, count.max(1))?;
        if new != name && count > 1 {
            self.rearrange(shape, "new_name", name.as_str().into(), Some(&name))?;
        }
        feature(Feature::Shape(shape))
    }

    /// Pastes the shape that was copied. False when cells were copied after it, or nothing.
    pub(super) fn paste_shape(&mut self, sheet: u32) -> Res<bool> {
        let Some(at) = self.excel.shapes.copied else {
            return Ok(false);
        };
        let chosen = self
            .excel
            .selections
            .get(&sheet)
            .and_then(|r| r.first().ok());
        let cell = chosen.unwrap_or(Area::cell(0, 0));
        let shape = self.copy_shape(at, Some((sheet, cell)))?;
        if let Value::Object(shape) = &shape
            && let Some(shape) = shape.as_excel()
        {
            self.excel.shapes.chosen = Some(Rc::new([shape.clone()]));
        }
        Ok(true)
    }

    /// Selects shapes in place of cells.
    fn choose_shape(&mut self, shape: Thing, sheet: u32, args: &Args) -> Res {
        let [replace] = args.bind(["replace"])?;
        if sheet != self.excel.active {
            return Err(Fault::excel("Select the sheet before its shapes."));
        }
        let mut chosen = vec![shape];
        if !self.truth(&replace, true)?
            && let Some(old) = &self.excel.shapes.chosen
        {
            chosen.splice(0..0, old.iter().cloned());
        }
        self.excel.shapes.chosen = Some(chosen.into());
        Ok(Value::Bool(true))
    }

    pub(super) fn shape_get(&mut self, at: usize, name: &str, args: &Args) -> Res {
        let own = || Thing::Feature(Feature::Shape(at));
        let place = ["left", "top", "width", "height"];
        if let Some(place) = place.iter().position(|p| *p == name) {
            return Ok(self.shape_place(at)?[place].into());
        }
        let known = self.known_shape(at)?;
        match name {
            "" | "name" => Ok(known.name.into()),
            "delete" => {
                self.delete_shape(at)?;
                Ok(Value::Bool(true))
            }
            "select" | "activate" => self.choose_shape(own(), known.sheet, args),
            "textframe" | "textframe2" => part(own(), Part::Frame),
            "characters" | "textrange" => {
                let letters = self.letters(args)?;
                part(own(), letters)
            }
            "font" => part(own(), Part::Font(None)),
            "fill" | "interior" => part(own(), Part::Fill),
            "line" | "border" => part(own(), Part::Line),
            "caption" | "text" | "horizontalalignment" | "verticalalignment" => {
                self.shape_part_get(&own(), &Part::Frame, name, args)
            }
            "hyperlink" => feature(Feature::ShapeLink(at)),
            "parent" => object(Thing::Sheet(known.sheet)),
            "duplicate" => {
                let copy = self.copy_shape(at, None)?;
                let Value::Object(shape) = &copy else {
                    return Ok(copy);
                };
                let shape = shape.as_excel().cloned();
                feature(Feature::Shapes(shape.into_iter().collect()))
            }
            "copy" | "cut" | "copypicture" => {
                args.all();
                self.excel.shapes.copied = Some(at);
                self.excel.clipboard = None;
                if name == "cut" {
                    return Err(Fault::with(
                        438,
                        "Macros cannot cut shapes here. Copy the shape, paste it, and delete it.",
                    ));
                }
                Ok(Value::Bool(true))
            }
            // Old code asks for the same shape in several ways.
            "drawingobject" | "oleformat" | "object" | "shaperange" => object(own()),
            "zorder" => {
                let [order] = args.bind(["zordercmd"])?;
                let order = match self.long(&order, 0)? {
                    0 | 4 => "front",
                    1 | 5 => "back",
                    2 => "forward",
                    3 => "backward",
                    _ => return Err(Fault::new(5)),
                };
                self.order_shape(at, order)
            }
            "bringtofront" => self.order_shape(at, "front"),
            "sendtoback" => self.order_shape(at, "back"),
            "flip" => {
                let [side] = args.bind(["flipcmd"])?;
                let (key, side) = match self.long(&side, 0)? {
                    0 => ("flip_horizontal", 0),
                    _ => ("flip_vertical", 1),
                };
                let is_flipped = self.drawing_of(at)?.setup.flips[side];
                self.change_shape(at, key, (!is_flipped).into())?;
                Ok(Value::Empty)
            }
            "incrementleft" | "incrementtop" | "incrementrotation" => {
                let [by] = args.bind(["increment"])?;
                let by = self.number(&by)?;
                match name {
                    "incrementrotation" => {
                        let now = f64::from(self.drawing_of(at)?.setup.rotation);
                        self.change_shape(at, "rotation", (now + by).rem_euclid(360.0).into())?;
                    }
                    _ => {
                        let mut place = self.shape_place(at)?;
                        let side = usize::from(name == "incrementtop");
                        place[side] = (place[side] + by).clamp(0.0, 100_000.0);
                        self.move_shape(at, place)?;
                    }
                }
                Ok(Value::Empty)
            }
            "scalewidth" | "scaleheight" => {
                let [factor, _, from] = args.bind(["factor", "relativetooriginalsize", "scale"])?;
                let factor = self.number(&factor)?;
                let from = self.long(&from, 0)?;
                let mut place = self.shape_place(at)?;
                let side = usize::from(name == "scaleheight");
                let size = place[side + 2] * factor;
                if !(0.0..=100_000.0).contains(&size) {
                    return Err(Fault::new(5));
                }
                // It can stay at its start, its middle, or its end.
                let grown = size - place[side + 2];
                let share = [0.0, 0.5, 1.0].get(from as usize).copied().unwrap_or(0.0);
                place[side] = (place[side] - grown * share).max(0.0);
                place[side + 2] = size;
                self.move_shape(at, place)?;
                Ok(Value::Empty)
            }
            "topleftcell" | "bottomrightcell" => {
                let [left, top, width, height] = self.shape_place(at)?;
                let model = self.excel.book.sheet(known.sheet)?;
                let (row, col, ..) = match name {
                    "topleftcell" => cell_at(model, left, top),
                    _ => cell_at(model, left + width, top + height),
                };
                Ok(self.excel.cells(known.sheet, Area::cell(row, col)))
            }
            "group" | "ungroup" | "regroup" => Err(Fault::with(
                438,
                "Macros cannot group shapes here. Change them together with Shapes.Range(Array(...)).",
            )),
            "groupitems" => Err(Fault::with(
                438,
                "Macros can only change a group of shapes as a whole here.",
            )),
            "controlformat" | "linkformat" => Err(Fault::with(
                438,
                "Macros cannot use form controls and linked pictures here.",
            )),
            "shadow"
            | "threed"
            | "glow"
            | "softedge"
            | "reflection"
            | "pictureformat"
            | "texteffect"
            | "adjustments"
            | "nodes"
            | "pickup"
            | "apply"
            | "setshapesdefaultproperties" => {
                args.all();
                self.excel.note(LEFT_OUT);
                object(Thing::Decoration)
            }
            _ => {
                let drawing = self.drawing_of(at)?;
                self.shape_fact(&drawing, at, name)
            }
        }
    }

    /// Members that only tell something about a shape.
    fn shape_fact(&mut self, drawing: &Drawing, at: usize, name: &str) -> Res {
        let shape = match &drawing.kind {
            DrawingKind::Shape(shape) => Some(&**shape),
            _ => None,
        };
        let setup = &drawing.setup;
        let known = self.known_shape(at)?;
        Ok(match name {
            "type" => Value::Long(match &drawing.kind {
                DrawingKind::Shape(shape) if shape.is_text_box => 17,
                DrawingKind::Shape(shape) if shape.is_line => 9,
                DrawingKind::Shape(shape) if shape.outline.is_empty() => 5,
                DrawingKind::Shape(_) => 1,
                DrawingKind::Chart(_) => 3,
                DrawingKind::Picture { .. } => 13,
                DrawingKind::Other(_) => 6,
            }),
            "autoshapetype" => {
                let outline = shape.map_or("", |s| s.outline.as_str());
                let number = OUTLINES.iter().position(|o| *o == outline);
                // This number stands for shapes that have none of their own.
                Value::Long(number.map_or(-2, |i| i as i32 + 1))
            }
            "visible" => {
                let sheet = self.excel.book.sheet(known.sheet)?;
                let shown = sheet.drawings.iter().filter(|d| d.name == known.name);
                let is_shown = shown.count() >= known.nth;
                Value::Long(-i32::from(is_shown))
            }
            "rotation" => f64::from(setup.rotation).into(),
            "horizontalflip" => Value::Long(-i32::from(setup.flips[0])),
            "verticalflip" => Value::Long(-i32::from(setup.flips[1])),
            "alternativetext" => setup.alt_text.as_str().into(),
            "title" => "".into(),
            "lockaspectratio" => Value::Long(-i32::from(setup.keeps_ratio)),
            "placement" => Value::Long(match setup.placement {
                Placement::MoveAndSize => 1,
                Placement::Move => 2,
                Placement::Free => 3,
            }),
            "onaction" => setup.macro_name.clone().unwrap_or_default().into(),
            "connector" => Value::Long(-i32::from(shape.is_some_and(|s| s.is_line))),
            "hastextframe" => Value::Long(-i32::from(shape.is_some_and(|s| !s.is_line))),
            "haschart" => Value::Long(-i32::from(matches!(drawing.kind, DrawingKind::Chart(_)))),
            "hastable" | "hassmartart" | "child" => Value::Long(0),
            "locked" | "printobject" | "enabled" => Value::Bool(true),
            "zorderposition" | "id" | "index" => {
                let own = Thing::Feature(Feature::Shape(at));
                let all = self.shapes_on(known.sheet)?;
                let place = all.iter().position(|s| super::is_same(&s.1, &own));
                place.map_or(0, |i| i + 1).into()
            }
            _ => return no_member(),
        })
    }

    fn order_shape(&mut self, at: usize, order: &str) -> Res {
        let sheet = self.known_shape(at)?.sheet;
        self.rearrange(at, "order", order.into(), None)?;
        // Each step counts, so the next one is an operation of its own.
        self.excel.shapes.open = None;
        self.settle_charts(sheet)?;
        Ok(Value::Empty)
    }

    pub(super) fn shape_put(&mut self, at: usize, name: &str, value: Value) -> Res<()> {
        let own = Thing::Feature(Feature::Shape(at));
        match name {
            "left" | "top" | "width" | "height" => {
                let points = self.points(&value)?;
                let mut place = self.shape_place(at)?;
                let side = ["left", "top", "width", "height"]
                    .iter()
                    .position(|p| *p == name)
                    .unwrap_or(0);
                if side >= 2 && self.keeps_ratio(at)? && place[side] > 0.0 {
                    place[5 - side] *= points / place[side];
                }
                place[side] = points;
                self.move_shape(at, place)
            }
            "name" => {
                let new = self.text(&value)?;
                if new.trim().is_empty() || new.chars().count() > 255 {
                    return Err(Fault::excel("The name of a shape has 1 to 255 characters."));
                }
                match new == self.known_shape(at)?.name {
                    true => Ok(()),
                    false => self.rearrange(at, "new_name", new.as_str().into(), Some(&new)),
                }
            }
            "visible" => {
                let is_shown = self.truth(&value, true)?;
                let sheet = self.known_shape(at)?.sheet;
                self.rearrange(at, "hidden", (!is_shown).into(), None)?;
                self.settle_charts(sheet)
            }
            "rotation" => {
                let degrees = self.number(&value)?.rem_euclid(360.0);
                self.change_shape(at, "rotation", degrees.into())
            }
            "onaction" => {
                let action = self.text(&value)?;
                let action = self.own_macro(&action)?;
                self.change_shape(at, "macro", action.map_or(Json::Null, Into::into))
            }
            "alternativetext" => {
                let text = self.text(&value)?;
                self.change_shape(at, "alt_text", text.into())
            }
            "placement" => {
                let placement = match self.long(&value, 1)? {
                    1 => "move_and_size",
                    2 => "move",
                    3 => "free",
                    _ => return Err(Fault::new(5)),
                };
                self.change_shape(at, "placement", placement.into())
            }
            "lockaspectratio" => {
                let keeps = self.truth(&value, false)?;
                self.change_shape(at, "keep_ratio", keeps.into())
            }
            "autoshapetype" => {
                let outline = outline_of(self.long(&value, 1)?)?;
                self.change_shape(at, "type", outline.into())
            }
            "caption" | "text" | "value" | "horizontalalignment" | "verticalalignment" => {
                self.shape_part_put(&own, &Part::Frame, name, value)
            }
            "shapestyle" => {
                let style = self.long(&value, 1)?;
                self.shape_style_put(at, style)
            }
            "locked" | "printobject" | "enabled" | "title" | "autosize" | "blackwhitemode"
            | "orientation" | "addindent" | "roundedcorners" | "shadow" | "backgroundstyle" => {
                self.excel.note(LEFT_OUT);
                Ok(())
            }
            _ => no_member(),
        }
    }

    fn keeps_ratio(&mut self, at: usize) -> Res<bool> {
        let last = self.excel.book.last_logged();
        let open = self.excel.shapes.open.as_ref();
        // A shape that was just made has no such rule yet.
        if let Some(open) = open.filter(|o| o.shape == at && Some(o.at) == last && o.is_new) {
            return Ok(self.excel.book.logged(open.at)["keep_ratio"] == true);
        }
        Ok(self.drawing_of(at)?.setup.keeps_ratio)
    }

    /// The name of a macro in this workbook, without the name of the file before it.
    pub(super) fn own_macro(&mut self, text: &str) -> Res<Option<String>> {
        let text = text.trim();
        let name = match text.rsplit_once('!') {
            Some((file, name)) => {
                let file = file.trim_matches('\'').replace("''", "'");
                if !file.eq_ignore_ascii_case(&self.excel.file_name) && file != "[0]" {
                    return self.refuse("run macros of other workbooks (OnAction)");
                }
                name
            }
            None => text,
        };
        Ok(Some(name.to_owned()).filter(|n| !n.is_empty()))
    }

    /// Several shapes. What they are asked for is told about the first of them.
    pub(super) fn shape_range_get(&mut self, shapes: &[Thing], name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(shapes.len().into()),
            "" | "item" if !args.is_empty() || name == "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                if let Value::Text(text) = &index {
                    for shape in shapes {
                        let name = self.excel_get(shape, "name", &Args::default())?;
                        if to_text(&name)?.eq_ignore_ascii_case(text) {
                            return object(shape.clone());
                        }
                    }
                    return Err(Fault::new(9));
                }
                let at = usize::try_from(to_long(&index)? - 1).ok();
                let shape = at.and_then(|i| shapes.get(i)).cloned();
                object(shape.ok_or_else(|| Fault::new(9))?)
            }
            "shaperange" => feature(Feature::Shapes(shapes.into())),
            "select" => {
                args.all();
                self.excel.shapes.chosen = Some(shapes.into());
                Ok(Value::Bool(true))
            }
            "group" | "regroup" | "distribute" => Err(Fault::with(
                438,
                "Macros cannot group or spread shapes here. Change them together with Shapes.Range(Array(...)).",
            )),
            "align" => {
                let [side, _] = args.bind(["aligncmd", "relativeto"])?;
                let side = self.long(&side, 0)?;
                self.align_shapes(shapes, side)
            }
            // A part of several shapes has to reach all of them.
            "textframe" | "textframe2" | "fill" | "line" | "font" | "characters" | "interior"
            | "border" => {
                let own = Thing::Feature(Feature::Shapes(shapes.into()));
                match name {
                    "textframe" | "textframe2" => part(own, Part::Frame),
                    "fill" | "interior" => part(own, Part::Fill),
                    "line" | "border" => part(own, Part::Line),
                    "font" => part(own, Part::Font(None)),
                    _ => {
                        let letters = self.letters(args)?;
                        part(own, letters)
                    }
                }
            }
            "delete" | "zorder" | "flip" | "incrementleft" | "incrementtop"
            | "incrementrotation" | "scalewidth" | "scaleheight" | "bringtofront"
            | "sendtoback" => {
                for shape in shapes {
                    self.excel_get(shape, name, args)?;
                }
                Ok(Value::Empty)
            }
            _ => match shapes {
                [] => Err(Fault::with(424, "There are no shapes.")),
                [first, ..] => self.excel_get(first, name, args),
            },
        }
    }

    fn align_shapes(&mut self, shapes: &[Thing], side: i32) -> Res {
        let mut places = Vec::new();
        for shape in shapes {
            let mut place = [0.0; 4];
            for (value, name) in place.iter_mut().zip(["left", "top", "width", "height"]) {
                let own = self.excel_get(shape, name, &Args::default())?;
                *value = super::super::convert::to_double(&own)?;
            }
            places.push(place);
        }
        // Left, center, right, and the same from top to bottom.
        let axis = usize::from(side >= 3);
        let share = [0.0, 0.5, 1.0][(side.rem_euclid(3)) as usize];
        let start = places.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
        let end = places.iter().map(|p| p[axis] + p[axis + 2]);
        let end = end.fold(f64::NEG_INFINITY, f64::max);
        for (shape, place) in shapes.iter().zip(&places) {
            let new = start + (end - start - place[axis + 2]) * share;
            let name = if axis == 0 { "left" } else { "top" };
            self.excel_put(shape, name, &Args::default(), new.max(0.0).into())?;
        }
        Ok(Value::Empty)
    }

    /// What Selection is while shapes are selected.
    pub(super) fn chosen_shapes(&self) -> Option<Thing> {
        let chosen = self.excel.shapes.chosen.clone()?;
        Some(match &*chosen {
            [one] => one.clone(),
            _ => Thing::Feature(Feature::Shapes(chosen)),
        })
    }

    pub(super) fn chosen_sheets(&self) -> Thing {
        let sheets = self.excel.chosen_sheets.iter().copied();
        let known = sheets.filter(|id| self.excel.book.index(*id).is_ok());
        let mut sheets: Vec<u32> = known.collect();
        // The order of the tabs counts, not the one in which they were selected.
        sheets.sort_by_key(|id| self.excel.book.index(*id).unwrap_or(usize::MAX));
        if !sheets.contains(&self.excel.active) {
            sheets = vec![self.excel.active];
        }
        Thing::Sheets(SheetKind::Listed(sheets.into()))
    }
}

/// Where a shape is, as the operations take it: a cell, and how far the shape is from its corner.
fn set_place(op: &mut Json, sheet: &crate::sheets::model::Sheet, place: [f64; 4]) {
    let [left, top, width, height] = place;
    let (mut row, mut col, mut dx, mut dy) = cell_at(sheet, left, top);
    if row >= MAX_ROWS - 1 {
        (row, dy) = (MAX_ROWS - 1, 0.0);
    }
    if col >= MAX_COLS - 1 {
        (col, dx) = (MAX_COLS - 1, 0.0);
    }
    debug_assert!(left_of(sheet, col) <= left && top_of(sheet, row) <= top);
    op["at"] = full_name(&sheet.name, Area::cell(row, col)).into();
    (op["dx"], op["dy"]) = (dx.into(), dy.into());
    (op["width"], op["height"]) = (width.into(), height.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_shapes_have_the_names_that_excel_gives_them() {
        let names = [
            "rect",
            "rightArrow",
            "flowChartDecision",
            "text_box",
            "line",
        ];
        assert_eq!(
            names.map(usual_name),
            [
                "Rectangle",
                "Right Arrow",
                "Decision",
                "TextBox",
                "Straight Connector"
            ]
        );
        assert_eq!(outline_of(5).unwrap(), "roundRect");
        assert_eq!(outline_of(92).unwrap(), "star5");
        assert_eq!(outline_of(108).unwrap(), "cloudCallout");
        assert!(outline_of(0).is_err() && outline_of(9_999).is_err());
    }
}
