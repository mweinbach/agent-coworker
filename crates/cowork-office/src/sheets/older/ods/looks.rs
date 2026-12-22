//! The looks of cells, from the styles of the file.

use std::collections::HashMap;

use super::styles::{CELL, DEFAULT, Props, Styles};
use super::values::points;
use crate::sheets::numfmt::builtin_id;
use crate::sheets::older::book::Book;
use crate::sheets::older::changes::{font_element, number_format};
use crate::sheets::older::looks::{
    Align, Border, Change, Color, Edge, Fill, Font, Format, NamedStyle, Tone, script_name,
    style_name, underline_name,
};
use crate::sheets::styles::hex;
use crate::sheets::xml::Element;

/// Cell styles that Excel accepts in one workbook.
const MAX_LOOKS: usize = 64_000;
/// The number of the first format that a workbook defines itself.
const OWN_FORMATS: u32 = 164;
/// The width of one step of an indent, in points.
const INDENT: f64 = 10.0;

pub fn rgb(color: [u8; 3]) -> Color {
    Color::new(Tone::Rgb(color))
}

/// The font of a text, on top of nothing.
pub fn font_of(props: &Props, styles: &Styles) -> Font {
    let is_on = |name: &str| {
        props
            .get(name)
            .is_some_and(|v| v != "none" && !v.is_empty())
    };
    let underline = if !is_on("style:text-underline-style") {
        0
    } else if props.is("style:text-underline-type", "double") {
        2
    } else {
        1
    };
    let weight = props.get("fo:font-weight").unwrap_or_default();
    let slope = props.get("fo:font-style").unwrap_or("normal");
    let place = props.get("style:text-position").unwrap_or_default();
    let raised = place.split_whitespace().next().unwrap_or_default();
    let script =
        if raised == "super" || raised.starts_with(|c: char| c.is_ascii_digit() && c != '0') {
            1
        } else if raised == "sub" || raised.starts_with('-') {
            2
        } else {
            0
        };
    let is_automatic = props.is("style:use-window-font-color", "true");
    Font {
        name: styles
            .font_name(props)
            .unwrap_or_else(|| "Liberation Sans".into()),
        size: props.points("fo:font-size").unwrap_or(10.0),
        bold: weight == "bold" || weight.parse::<u32>().is_ok_and(|w| w >= 600),
        italic: slope != "normal",
        strike: is_on("style:text-line-through-style") || is_on("style:text-line-through-type"),
        outline: props.is("style:text-outline", "true"),
        shadow: is_on("fo:text-shadow"),
        underline,
        script,
        color: props
            .color("fo:color")
            .filter(|c| !is_automatic && *c != [0; 3])
            .map(rgb),
        ..Font::default()
    }
}

/// A border such as `0.74pt solid #000000`. None where there is no line.
fn edge(text: &str) -> Option<Edge> {
    let mut width = 0.75;
    let mut kind = "none";
    let mut color = None;
    for word in text.split_whitespace() {
        if let Some(own) = points(word) {
            width = own;
        } else if let Some(own) = hex(word).filter(|_| word.starts_with('#')) {
            color = Some(rgb(own));
        } else {
            kind = word;
        }
    }
    let is_wide = width >= 1.2;
    let line = match kind {
        "none" | "hidden" => return None,
        "double" | "double-thin" => 6,
        "dotted" => 4,
        "dashed" | "fine-dashed" => 3 + 5 * u32::from(is_wide),
        "dash-dot" => 9 + u32::from(is_wide),
        "dash-dot-dot" => 11 + u32::from(is_wide),
        _ if width >= 2.2 => 5,
        _ if is_wide => 2,
        _ if width < 0.2 => 7,
        _ => 1,
    };
    Some(Edge { line, color })
}

fn border_of(props: &Props) -> Border {
    let side = |name: &str| props.get(name).and_then(edge);
    let (down, up) = (side("style:diagonal-tl-br"), side("style:diagonal-bl-tr"));
    Border {
        left: side("fo:border-left"),
        right: side("fo:border-right"),
        top: side("fo:border-top"),
        bottom: side("fo:border-bottom"),
        diagonal: down.or(up),
        is_down: down.is_some(),
        is_up: up.is_some(),
        ..Border::default()
    }
}

fn fill_of(props: &Props) -> Fill {
    let color = props.color("fo:background-color");
    Fill {
        pattern: Some(u32::from(color.is_some())),
        front: color.map(rgb),
        ..Fill::default()
    }
}

fn align_of(props: &Props) -> Align {
    // Numbers go right and text goes left unless the file says that the place is fixed.
    let is_fixed = !props.is("style:text-align-source", "value-type");
    let horizontal = if props.is("style:repeat-content", "true") {
        Some(4)
    } else {
        match props.get("fo:text-align").filter(|_| is_fixed) {
            Some("start" | "left") => Some(1),
            Some("center") => Some(2),
            Some("end" | "right") => Some(3),
            Some("justify") if props.is("css3t:text-justify", "distribute") => Some(7),
            Some("justify") => Some(5),
            _ => None,
        }
    };
    let vertical = match props.get("style:vertical-align") {
        Some("top") => 0,
        Some("middle") => 1,
        Some("justify") => 3,
        _ => 2,
    };
    let turn = props.number("style:rotation-angle").unwrap_or(0.0);
    let turn = turn.rem_euclid(360.0).round() as u16;
    let rotation = if props.is("style:direction", "ttb") {
        255
    } else {
        // Excel counts on from 90 for text that goes down.
        match turn {
            0..=90 => turn,
            91..=180 => 90,
            181..=270 => 180,
            _ => 90 + (360 - turn),
        }
    };
    let indent = props.points("fo:margin-left").unwrap_or(0.0);
    Align {
        horizontal,
        vertical: Some(vertical),
        is_wrapped: Some(props.is("fo:wrap-option", "wrap")),
        rotation: Some(rotation),
        indent: (indent > 0.0 && horizontal.is_some())
            .then(|| (indent / INDENT).round().clamp(1.0, 250.0) as u16),
        shrinks: Some(props.is("style:shrink-to-fit", "true")),
        reading_order: match props.get("style:writing-mode") {
            Some("rl-tb" | "rl") => Some(2),
            Some("lr-tb" | "lr") => Some(1),
            _ => None,
        },
        ..Align::default()
    }
}

/// The cell formats that the new workbook has so far.
#[derive(Default)]
pub struct Looks {
    /// The cell format of each style that is in use.
    cells: HashMap<String, u32>,
    fonts: HashMap<String, usize>,
    numbers: HashMap<String, u32>,
    /// The cell styles by name, with what they look like.
    bases: HashMap<String, (usize, Format)>,
    changes: HashMap<String, Option<usize>>,
    known: HashMap<String, u32>,
}

impl Looks {
    /// Adds the cell styles that people see. The default one comes first.
    pub fn new(styles: &Styles, book: &mut Book) -> Self {
        let mut looks = Self::default();
        let others = styles.named.iter().filter(|n| *n != DEFAULT).cloned();
        for name in std::iter::once(DEFAULT.to_owned()).chain(others) {
            if looks.bases.contains_key(&name) || looks.bases.len() >= MAX_LOOKS {
                continue;
            }
            let format = looks.format(&styles.props(CELL, &name), styles, book);
            let base = book.looks.bases.len();
            book.looks.bases.push(format.element());
            let shown = styles
                .find(CELL, &name)
                .and_then(|s| s.attr("style:display-name"))
                .unwrap_or_else(|| name.clone());
            let shown = if name == DEFAULT { "Normal" } else { &shown };
            let builtin = (0..54).find(|n| style_name(*n, 0).as_deref() == Some(shown));
            let style = NamedStyle {
                name: shown.to_owned(),
                base,
                builtin: builtin.map(|n| (n, 0)),
                is_hidden: false,
                is_custom: builtin.is_some_and(|n| n != 0),
            };
            book.looks.styles.push(style.element());
            looks.bases.insert(name, (base, format));
        }
        looks.number(DEFAULT, styles, book);
        looks
    }

    fn font(&mut self, font: &Font, book: &mut Book) -> usize {
        let e = font.element("font", "name");
        *self.fonts.entry(e.to_xml()).or_insert_with(|| {
            book.looks.fonts.push(e);
            book.looks.fonts.len() - 1
        })
    }

    /// The number of a format code.
    fn code(&mut self, code: &str, book: &mut Book) -> u32 {
        if let Some(id) = builtin_id(code) {
            return id;
        }
        let next = OWN_FORMATS + self.numbers.len() as u32;
        *self.numbers.entry(code.to_owned()).or_insert_with(|| {
            book.looks.numbers.insert(next, code.to_owned());
            next
        })
    }

    fn format(&mut self, props: &Props, styles: &Styles, book: &mut Book) -> Format {
        let code = props
            .get("style:data-style-name")
            .and_then(|n| styles.number_code(n));
        let guard = props.get("style:cell-protect").unwrap_or("protected");
        if props.get("background-image").is_some() {
            book.note("Pictures behind cells are left out.");
        }
        Format {
            number: code.map_or(0, |c| self.code(&c, book)),
            font: self.font(&font_of(props, styles), book),
            fill: book.looks.add_fill(&fill_of(props)),
            border: book.looks.add_border(&border_of(props)),
            align: align_of(props),
            is_locked: guard.contains("protected"),
            is_hidden: guard.contains("hidden"),
            ..Format::default()
        }
    }

    /// The number of the cell format for a style.
    pub fn number(&mut self, name: &str, styles: &Styles, book: &mut Book) -> u32 {
        if let Some(number) = self.cells.get(name) {
            return *number;
        }
        if book.looks.cells.len() >= MAX_LOOKS {
            book.note("The workbook has more looks of cells than Excel can hold, so some cells look plain now.");
            return 0;
        }
        let mut format = self.format(&styles.props(CELL, name), styles, book);
        let parent = styles.named_parent(name).unwrap_or_else(|| DEFAULT.into());
        if let Some((base, look)) = self.bases.get(&parent) {
            format.parent = Some(*base);
            let align = |f: &Format| f.align.element().map(|e| e.to_xml());
            let differs = [
                format.number != look.number,
                format.font != look.font,
                align(&format) != align(look),
                format.border != look.border,
                format.fill != look.fill,
                (format.is_locked, format.is_hidden) != (look.is_locked, look.is_hidden),
            ];
            for (bit, differs) in differs.into_iter().enumerate() {
                format.used |= u8::from(differs) << bit;
            }
        }
        let e = format.element();
        let number = *self.known.entry(e.to_xml()).or_insert_with(|| {
            book.looks.cells.push(e);
            book.looks.cells.len() as u32 - 1
        });
        self.cells.insert(name.to_owned(), number);
        number
    }

    /// The number of what a style changes when a rule applies it. None when it changes nothing.
    pub fn change(&mut self, name: &str, styles: &Styles, book: &mut Book) -> Option<usize> {
        if let Some(number) = self.changes.get(name) {
            return *number;
        }
        let number = book
            .looks
            .add_change(change_of(&styles.changes(name), styles));
        self.changes.insert(name.to_owned(), number);
        number
    }
}

fn change_of(props: &Props, styles: &Styles) -> Change {
    let own = font_of(props, styles);
    let mut font: Vec<(&'static str, Element)> = Vec::new();
    for (tag, name, is_on) in [
        ("b", "fo:font-weight", own.bold),
        ("i", "fo:font-style", own.italic),
        ("strike", "style:text-line-through-style", own.strike),
    ] {
        if props.get(name).is_some() {
            font.push((tag, Element::new(tag).with("val", u8::from(is_on))));
        }
    }
    if props.get("style:text-underline-style").is_some() {
        let line = underline_name(own.underline).unwrap_or("none");
        font.push(("u", Element::new("u").with("val", line)));
    }
    if let Some(script) = script_name(own.script) {
        font.push(("vertAlign", Element::new("vertAlign").with("val", script)));
    }
    if props.color("fo:color").is_some() {
        let color = own.color.unwrap_or_else(|| rgb([0; 3]));
        font.push(("color", color.element("color")));
    }
    let code = props
        .get("style:data-style-name")
        .and_then(|n| styles.number_code(n));
    let has_border = ["left", "right", "top", "bottom"]
        .iter()
        .any(|side| props.get(&format!("fo:border-{side}")).is_some());
    let fill = props.get("fo:background-color").map(|_| {
        let color = props.color("fo:background-color");
        // The background is what fills a cell in a rule.
        Fill {
            pattern: color.is_none().then_some(0),
            back: color.map(rgb),
            ..Fill::default()
        }
    });
    Change {
        font: font_element(font),
        number: number_format(None, code),
        fill: fill.map(|f| f.element()),
        border: has_border.then(|| border_of(props).element(true)),
        ..Change::default()
    }
}
