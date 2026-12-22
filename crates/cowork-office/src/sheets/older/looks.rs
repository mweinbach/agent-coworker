//! The styles part of the new workbook: number formats, fonts, fills, borders, and what combines them.

use std::collections::{BTreeMap, HashMap};

use super::bytes::Bytes;
use crate::sheets::xml::{Document, Element};

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// Excel refuses files with more cell formats than this.
pub const MAX_FORMATS: usize = 65_000;
pub const MAX_STOPS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    /// The color of text or of the window, whatever that is on the computer.
    Auto,
    /// A place in the palette of the workbook.
    Indexed(u32),
    Rgb([u8; 3]),
    Theme(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub tone: Tone,
    /// Lighter above zero and darker below, from -1 to 1.
    pub tint: f64,
}

impl Color {
    pub fn new(tone: Tone) -> Self {
        Self { tone, tint: 0.0 }
    }

    pub fn indexed(index: u32) -> Self {
        Self::new(match index {
            0x7FFF => Tone::Auto,
            index => Tone::Indexed(index),
        })
    }

    fn with_shade(tone: Tone, shade: i16) -> Self {
        Self {
            tone,
            tint: f64::from(shade) / 32_767.0,
        }
    }

    /// The eight bytes that .xlsb files and the newer records of .xls files have.
    pub fn read(bytes: &mut Bytes<'_>) -> Option<Self> {
        let kind = bytes.u8()? >> 1;
        let index = bytes.u8()?;
        let shade = bytes.i16()?;
        let rgba = bytes.take(4)?;
        let tone = match kind {
            1 => Self::indexed(index.into()).tone,
            2 => Tone::Rgb([rgba[0], rgba[1], rgba[2]]),
            3 => Tone::Theme(index.into()),
            _ => Tone::Auto,
        };
        Some(Self::with_shade(tone, shade))
    }

    /// The kind and the value of a color that stand apart in the record.
    pub fn of_kind(kind: u16, value: u32, tint: f64) -> Self {
        let tone = match kind {
            1 => Self::indexed(value).tone,
            2 => {
                let [r, g, b, _] = value.to_le_bytes();
                Tone::Rgb([r, g, b])
            }
            3 => Tone::Theme(value),
            _ => Tone::Auto,
        };
        Self { tone, tint }
    }

    /// The sixteen bytes that extend the colors of an .xls.
    pub fn read_full(bytes: &mut Bytes<'_>) -> Option<Self> {
        let kind = bytes.u16()?;
        let shade = bytes.i16()?;
        let value = bytes.u32()?;
        bytes.skip(8)?;
        Some(Self::of_kind(kind, value, f64::from(shade) / 32_767.0))
    }

    pub fn element(self, name: &str) -> Element {
        let mut e = Element::new(name);
        match self.tone {
            Tone::Auto => e.set_attr("auto", "1"),
            Tone::Indexed(index) => e.set_attr("indexed", &index.to_string()),
            Tone::Rgb([r, g, b]) => e.set_attr("rgb", &format!("FF{r:02X}{g:02X}{b:02X}")),
            Tone::Theme(index) => e.set_attr("theme", &index.to_string()),
        }
        if self.tint != 0.0 && self.tone != Tone::Auto {
            e.set_attr("tint", &self.tint.to_string());
        }
        e
    }
}

#[derive(Debug, Clone, Default)]
pub struct Font {
    pub name: String,
    /// Points.
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub outline: bool,
    pub shadow: bool,
    pub condense: bool,
    pub extend: bool,
    pub underline: u8,
    pub script: u16,
    pub family: u8,
    pub charset: u8,
    pub scheme: u8,
    pub color: Option<Color>,
}

pub fn underline_name(code: u8) -> Option<&'static str> {
    Some(match code {
        1 => "single",
        2 => "double",
        0x21 => "singleAccounting",
        0x22 => "doubleAccounting",
        _ => return None,
    })
}

pub fn script_name(code: u16) -> Option<&'static str> {
    Some(match code {
        1 => "superscript",
        2 => "subscript",
        _ => return None,
    })
}

pub fn scheme_name(code: u8) -> Option<&'static str> {
    Some(match code {
        1 => "major",
        2 => "minor",
        _ => return None,
    })
}

impl Font {
    /// `name_tag` is `name` in the styles and `rFont` in formatted text, which also list their
    /// parts in different orders.
    pub fn element(&self, tag: &str, name_tag: &str) -> Element {
        let mut e = Element::new(tag);
        let val = |name: &str, value: &dyn std::fmt::Display| Element::new(name).with("val", value);
        let name = (!self.name.is_empty()).then(|| val(name_tag, &self.name));
        let charset = (self.charset > 1).then(|| val("charset", &self.charset));
        let family = (1..=14)
            .contains(&self.family)
            .then(|| val("family", &self.family));
        let is_run = name_tag == "rFont";
        if is_run {
            for part in [&name, &charset, &family].into_iter().flatten() {
                e.push(part.clone());
            }
        }
        for (tag, is_on) in [
            ("b", self.bold),
            ("i", self.italic),
            ("strike", self.strike),
            ("condense", self.condense),
            ("extend", self.extend),
            ("outline", self.outline),
            ("shadow", self.shadow),
        ] {
            if is_on {
                e.push(Element::new(tag));
            }
        }
        let underline = underline_name(self.underline).map(|u| match u {
            "single" => Element::new("u"),
            other => val("u", &other),
        });
        let script = script_name(self.script).map(|s| val("vertAlign", &s));
        let size = val("sz", &self.size.clamp(1.0, 409.0));
        let color = self.color.map(|c| c.element("color"));
        if is_run {
            e.children.extend(
                [color, Some(size), underline, script]
                    .into_iter()
                    .flatten()
                    .map(crate::sheets::xml::Node::Element),
            );
        } else {
            for part in [underline, script, Some(size), color, name, family, charset]
                .into_iter()
                .flatten()
            {
                e.push(part);
            }
        }
        if let Some(scheme) = scheme_name(self.scheme) {
            e.push(val("scheme", &scheme));
        }
        e
    }
}

const PATTERNS: [&str; 19] = [
    "none",
    "solid",
    "mediumGray",
    "darkGray",
    "lightGray",
    "darkHorizontal",
    "darkVertical",
    "darkDown",
    "darkUp",
    "darkGrid",
    "darkTrellis",
    "lightHorizontal",
    "lightVertical",
    "lightDown",
    "lightUp",
    "lightGrid",
    "lightTrellis",
    "gray125",
    "gray0625",
];

pub fn pattern_name(code: u32) -> &'static str {
    PATTERNS.get(code as usize).unwrap_or(&"none")
}

const LINES: [&str; 14] = [
    "none",
    "thin",
    "medium",
    "dashed",
    "dotted",
    "thick",
    "double",
    "hair",
    "mediumDashed",
    "dashDot",
    "mediumDashDot",
    "dashDotDot",
    "mediumDashDotDot",
    "slantDashDot",
];

pub fn line_name(code: u32) -> Option<&'static str> {
    LINES.get(code as usize).filter(|n| **n != "none").copied()
}

#[derive(Debug, Clone, Default)]
pub struct Gradient {
    pub is_path: bool,
    pub degree: f64,
    /// Left, right, top, and bottom of the inner rectangle.
    pub inner: [f64; 4],
    pub stops: Vec<(f64, Color)>,
}

impl Gradient {
    /// Everything but the colors.
    pub fn read(bytes: &mut Bytes<'_>) -> Option<Self> {
        let is_path = bytes.u32()? != 0;
        let degree = bytes.f64()?;
        let mut inner = [0.0; 4];
        for edge in &mut inner {
            *edge = bytes.f64()?;
        }
        Some(Self {
            is_path,
            degree,
            inner,
            stops: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Fill {
    pub pattern: Option<u32>,
    pub front: Option<Color>,
    pub back: Option<Color>,
    pub gradient: Option<Gradient>,
}

impl Fill {
    pub fn element(&self) -> Element {
        let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
        if let Some(gradient) = &self.gradient
            && !gradient.stops.is_empty()
        {
            let mut e = Element::new("gradientFill");
            if gradient.is_path {
                e.set_attr("type", "path");
                for (name, edge) in ["left", "right", "top", "bottom"]
                    .into_iter()
                    .zip(gradient.inner)
                {
                    e.set_attr(name, &finite(edge).to_string());
                }
            } else {
                e.set_attr("degree", &finite(gradient.degree).to_string());
            }
            for (place, color) in &gradient.stops {
                let stop = Element::new("stop").with("position", finite(*place).clamp(0.0, 1.0));
                e.push(stop.with_child(color.element("color")));
            }
            return Element::new("fill").with_child(e);
        }
        let mut e = Element::new("patternFill");
        if let Some(pattern) = self.pattern {
            e.set_attr("patternType", pattern_name(pattern));
        }
        if self.pattern != Some(0) {
            if let Some(front) = self.front {
                e.push(front.element("fgColor"));
            }
            if let Some(back) = self.back {
                e.push(back.element("bgColor"));
            }
        }
        Element::new("fill").with_child(e)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Edge {
    pub line: u32,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, Default)]
pub struct Border {
    pub left: Option<Edge>,
    pub right: Option<Edge>,
    pub top: Option<Edge>,
    pub bottom: Option<Edge>,
    pub diagonal: Option<Edge>,
    /// Between the cells of an area. Only for changes.
    pub vertical: Option<Edge>,
    pub horizontal: Option<Edge>,
    pub is_up: bool,
    pub is_down: bool,
}

impl Border {
    /// `is_change` leaves out the edges that stay as they are.
    pub fn element(&self, is_change: bool) -> Element {
        let mut e = Element::new("border");
        if self.is_up {
            e.set_attr("diagonalUp", "1");
        }
        if self.is_down {
            e.set_attr("diagonalDown", "1");
        }
        for (name, edge, is_usual) in [
            ("left", self.left, true),
            ("right", self.right, true),
            ("top", self.top, true),
            ("bottom", self.bottom, true),
            ("diagonal", self.diagonal, true),
            ("vertical", self.vertical, false),
            ("horizontal", self.horizontal, false),
        ] {
            let Some(edge) = edge else {
                if is_usual && !is_change {
                    e.push(Element::new(name));
                }
                continue;
            };
            let mut side = Element::new(name);
            if let Some(line) = line_name(edge.line) {
                side.set_attr("style", line);
                side.push(
                    edge.color
                        .unwrap_or(Color::new(Tone::Auto))
                        .element("color"),
                );
            }
            e.push(side);
        }
        e
    }
}

/// How text is placed. Missing parts stay as they are.
#[derive(Debug, Clone, Default)]
pub struct Align {
    pub horizontal: Option<u8>,
    pub vertical: Option<u8>,
    pub is_wrapped: Option<bool>,
    pub rotation: Option<u16>,
    pub indent: Option<u16>,
    pub relative_indent: Option<i32>,
    pub justifies_last: Option<bool>,
    pub shrinks: Option<bool>,
    pub reading_order: Option<u8>,
}

impl Align {
    pub fn element(&self) -> Option<Element> {
        const ACROSS: [&str; 8] = [
            "general",
            "left",
            "center",
            "right",
            "fill",
            "justify",
            "centerContinuous",
            "distributed",
        ];
        const DOWN: [&str; 5] = ["top", "center", "bottom", "justify", "distributed"];
        let mut e = Element::new("alignment");
        if let Some(name) = self.horizontal.and_then(|h| ACROSS.get(usize::from(h))) {
            e.set_attr("horizontal", name);
        }
        if let Some(name) = self.vertical.and_then(|v| DOWN.get(usize::from(v))) {
            e.set_attr("vertical", name);
        }
        if let Some(turn) = self.rotation.filter(|r| *r <= 180 || *r == 255) {
            e.set_attr("textRotation", &turn.to_string());
        }
        let flag = |on: bool| if on { "1" } else { "0" };
        if let Some(on) = self.is_wrapped {
            e.set_attr("wrapText", flag(on));
        }
        if let Some(indent) = self.indent {
            e.set_attr("indent", &indent.min(250).to_string());
        }
        if let Some(indent) = self.relative_indent {
            e.set_attr("relativeIndent", &indent.clamp(-250, 250).to_string());
        }
        if let Some(on) = self.justifies_last {
            e.set_attr("justifyLastLine", flag(on));
        }
        if let Some(on) = self.shrinks {
            e.set_attr("shrinkToFit", flag(on));
        }
        if let Some(order) = self.reading_order.filter(|o| *o <= 2) {
            e.set_attr("readingOrder", &order.to_string());
        }
        let is_set = e.attrs().next().is_some();
        is_set.then_some(e)
    }
}

/// The look of a cell, by the numbers of its parts.
#[derive(Debug, Clone, Default)]
pub struct Format {
    pub number: u32,
    pub font: usize,
    pub fill: usize,
    pub border: usize,
    /// The cell style it comes from. None for the look of a cell style.
    pub parent: Option<usize>,
    pub align: Align,
    pub is_locked: bool,
    pub is_hidden: bool,
    /// Whether the text was typed after an apostrophe.
    pub is_quoted: bool,
    pub has_button: bool,
    /// One bit each for number, font, alignment, border, fill, and protection.
    pub used: u8,
}

const PARTS: [&str; 6] = [
    "applyNumberFormat",
    "applyFont",
    "applyAlignment",
    "applyBorder",
    "applyFill",
    "applyProtection",
];

impl Format {
    /// The placement of text that a cell style leaves alone is not written.
    pub fn element(&self) -> Element {
        let mut e = Element::new("xf")
            .with("numFmtId", self.number)
            .with("fontId", self.font)
            .with("fillId", self.fill)
            .with("borderId", self.border);
        if let Some(parent) = self.parent {
            e.set_attr("xfId", &parent.to_string());
        }
        if self.is_quoted {
            e.set_attr("quotePrefix", "1");
        }
        if self.has_button {
            e.set_attr("pivotButton", "1");
        }
        for (bit, name) in PARTS.into_iter().enumerate() {
            let is_set = self.used >> bit & 1 != 0;
            // A cell says what it does not take from its style, and a style what it leaves alone.
            if is_set {
                e.set_attr(name, if self.parent.is_some() { "1" } else { "0" });
            }
        }
        // The usual placement goes without saying.
        let align = Align {
            horizontal: self.align.horizontal.filter(|h| *h != 0),
            vertical: self.align.vertical.filter(|v| *v != 2),
            is_wrapped: self.align.is_wrapped.filter(|on| *on),
            rotation: self.align.rotation.filter(|r| *r != 0),
            indent: self.align.indent.filter(|i| *i != 0),
            relative_indent: None,
            justifies_last: self.align.justifies_last.filter(|on| *on),
            shrinks: self.align.shrinks.filter(|on| *on),
            reading_order: self.align.reading_order.filter(|o| *o != 0),
        };
        if let Some(align) = align.element() {
            e.push(align);
        }
        if !self.is_locked || self.is_hidden {
            let mut protection = Element::new("protection");
            if !self.is_locked {
                protection.set_attr("locked", "0");
            }
            if self.is_hidden {
                protection.set_attr("hidden", "1");
            }
            e.push(protection);
        }
        e
    }
}

/// What a conditional format or a table style changes.
#[derive(Debug, Clone, Default)]
pub struct Change {
    pub font: Option<Element>,
    pub number: Option<(u32, String)>,
    pub fill: Option<Element>,
    pub align: Option<Element>,
    pub border: Option<Element>,
    pub protection: Option<Element>,
}

impl Change {
    pub fn element(self) -> Element {
        let number = self.number.map(|(id, code)| {
            Element::new("numFmt")
                .with("numFmtId", id)
                .with("formatCode", code)
        });
        let mut e = Element::new("dxf");
        for part in [
            self.font,
            number,
            self.fill,
            self.align,
            self.border,
            self.protection,
        ]
        .into_iter()
        .flatten()
        {
            e.push(part);
        }
        e
    }

    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.number.is_none()
            && self.fill.is_none()
            && self.align.is_none()
            && self.border.is_none()
            && self.protection.is_none()
    }
}

/// Parts that several formats can share.
#[derive(Debug, Default)]
struct Pool {
    items: Vec<Element>,
    known: HashMap<String, usize>,
}

impl Pool {
    fn add(&mut self, item: Element) -> usize {
        *self.known.entry(item.to_xml()).or_insert_with(|| {
            self.items.push(item);
            self.items.len() - 1
        })
    }
}

/// The styles part under construction. Lists that cells and other parts refer to by number keep the
/// order of the old file.
#[derive(Debug, Default)]
pub struct Looks {
    /// Only those that the workbook defines itself.
    pub numbers: BTreeMap<u32, String>,
    pub fonts: Vec<Element>,
    fills: Pool,
    borders: Pool,
    pub bases: Vec<Element>,
    pub cells: Vec<Element>,
    pub styles: Vec<Element>,
    pub changes: Vec<Element>,
    pub table_styles: Option<Element>,
    /// The first 64 colors that formats name by number, when the workbook has its own.
    pub palette: Vec<[u8; 3]>,
}

impl Looks {
    pub fn new() -> Self {
        let mut looks = Self::default();
        // Excel expects these two first.
        for pattern in [0, 17] {
            looks.add_fill(&Fill {
                pattern: Some(pattern),
                ..Fill::default()
            });
        }
        looks.add_border(&Border::default());
        looks
    }

    pub fn add_fill(&mut self, fill: &Fill) -> usize {
        self.fills.add(fill.element())
    }

    pub fn add_border(&mut self, border: &Border) -> usize {
        self.borders.add(border.element(false))
    }

    /// Adds a change unless it changes nothing, and returns its number.
    pub fn add_change(&mut self, change: Change) -> Option<usize> {
        if change.is_empty() || self.changes.len() >= MAX_FORMATS {
            return None;
        }
        self.changes.push(change.element());
        Some(self.changes.len() - 1)
    }

    pub fn into_document(self) -> Document {
        let list = |name: &str, items: Vec<Element>| {
            let mut e = Element::new(name).with("count", items.len());
            items.into_iter().for_each(|item| e.push(item));
            e
        };
        let mut root = Element::new("styleSheet").with("xmlns", MAIN);
        if !self.numbers.is_empty() {
            let numbers = self.numbers.into_iter().map(|(id, code)| {
                Element::new("numFmt")
                    .with("numFmtId", id)
                    .with("formatCode", code)
            });
            root.push(list("numFmts", numbers.collect()));
        }
        let mut fonts = self.fonts;
        if fonts.is_empty() {
            let usual = Font {
                name: "Arial".into(),
                size: 10.0,
                ..Font::default()
            };
            fonts.push(usual.element("font", "name"));
        }
        let plain = |parent| Format {
            parent,
            is_locked: true,
            ..Format::default()
        };
        let mut bases = self.bases;
        if bases.is_empty() {
            bases.push(plain(None).element());
        }
        let mut cells = self.cells;
        if cells.is_empty() {
            cells.push(plain(Some(0)).element());
        }
        let mut styles = self.styles;
        if styles.is_empty() {
            let normal = Element::new("cellStyle").with("name", "Normal");
            styles.push(normal.with("xfId", 0).with("builtinId", 0));
        }
        root.push(list("fonts", fonts));
        root.push(list("fills", self.fills.items));
        root.push(list("borders", self.borders.items));
        root.push(list("cellStyleXfs", bases));
        root.push(list("cellXfs", cells));
        root.push(list("cellStyles", styles));
        root.push(list("dxfs", self.changes));
        if let Some(styles) = self.table_styles {
            root.push(styles);
        }
        if !self.palette.is_empty() {
            let mut colors = Element::new("indexedColors");
            for [r, g, b] in self.palette {
                let rgb = format!("00{r:02X}{g:02X}{b:02X}");
                colors.push(Element::new("rgbColor").with("rgb", rgb));
            }
            root.push(Element::new("colors").with_child(colors));
        }
        Document::new(root)
    }
}

/// The names of the cell styles that Excel has built in, by their number.
pub fn style_name(number: u8, level: u8) -> Option<String> {
    const NAMES: [&str; 54] = [
        "Normal",
        "RowLevel_",
        "ColLevel_",
        "Comma",
        "Currency",
        "Percent",
        "Comma [0]",
        "Currency [0]",
        "Hyperlink",
        "Followed Hyperlink",
        "Note",
        "Warning Text",
        "",
        "",
        "",
        "Title",
        "Heading 1",
        "Heading 2",
        "Heading 3",
        "Heading 4",
        "Input",
        "Output",
        "Calculation",
        "Check Cell",
        "Linked Cell",
        "Total",
        "Good",
        "Bad",
        "Neutral",
        "Accent1",
        "20% - Accent1",
        "40% - Accent1",
        "60% - Accent1",
        "Accent2",
        "20% - Accent2",
        "40% - Accent2",
        "60% - Accent2",
        "Accent3",
        "20% - Accent3",
        "40% - Accent3",
        "60% - Accent3",
        "Accent4",
        "20% - Accent4",
        "40% - Accent4",
        "60% - Accent4",
        "Accent5",
        "20% - Accent5",
        "40% - Accent5",
        "60% - Accent5",
        "Accent6",
        "20% - Accent6",
        "40% - Accent6",
        "60% - Accent6",
        "Explanatory Text",
    ];
    let name = NAMES.get(usize::from(number)).filter(|n| !n.is_empty())?;
    Some(match number {
        1 | 2 => format!("{name}{}", u32::from(level) + 1),
        _ => (*name).to_owned(),
    })
}

/// A cell style in the list of the styles part.
pub struct NamedStyle {
    pub name: String,
    pub base: usize,
    /// The number and level of a style that Excel has built in.
    pub builtin: Option<(u8, u8)>,
    pub is_hidden: bool,
    pub is_custom: bool,
}

impl NamedStyle {
    pub fn element(&self) -> Element {
        let mut e = Element::new("cellStyle")
            .with("name", &self.name)
            .with("xfId", self.base);
        if let Some((number, level)) = self.builtin {
            e.set_attr("builtinId", &number.to_string());
            if matches!(number, 1 | 2) {
                e.set_attr("iLevel", &level.to_string());
            }
        }
        if self.is_hidden {
            e.set_attr("hidden", "1");
        }
        if self.is_custom {
            e.set_attr("customBuiltin", "1");
        }
        e
    }
}

/// One part of a table style, such as its header.
pub fn table_part(part: u32, size: u32, change: u32) -> Option<Element> {
    const PARTS: [&str; 28] = [
        "wholeTable",
        "headerRow",
        "totalRow",
        "firstColumn",
        "lastColumn",
        "firstRowStripe",
        "secondRowStripe",
        "firstColumnStripe",
        "secondColumnStripe",
        "firstHeaderCell",
        "lastHeaderCell",
        "firstTotalCell",
        "lastTotalCell",
        "firstSubtotalColumn",
        "secondSubtotalColumn",
        "thirdSubtotalColumn",
        "firstSubtotalRow",
        "secondSubtotalRow",
        "thirdSubtotalRow",
        "blankRow",
        "firstColumnSubheading",
        "secondColumnSubheading",
        "thirdColumnSubheading",
        "firstRowSubheading",
        "secondRowSubheading",
        "thirdRowSubheading",
        "pageFieldLabels",
        "pageFieldValues",
    ];
    let mut e = Element::new("tableStyleElement").with("type", PARTS.get(part as usize)?);
    if (5..=8).contains(&part) && (2..=9).contains(&size) {
        e.set_attr("size", &size.to_string());
    }
    if change != u32::MAX {
        e.set_attr("dxfId", &change.to_string());
    }
    Some(e)
}

pub fn table_styles(
    mut styles: Vec<Element>,
    table: Option<String>,
    pivot: Option<String>,
) -> Option<Element> {
    if styles.is_empty() && table.is_none() {
        return None;
    }
    let mut list = Element::new("tableStyles").with("count", styles.len());
    for (attribute, name) in [("defaultTableStyle", table), ("defaultPivotStyle", pivot)] {
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            list.set_attr(attribute, &name);
        }
    }
    for style in &mut styles {
        let count = style.elements().count();
        style.set_attr("count", &count.to_string());
        list.push(style.clone());
    }
    Some(list)
}
