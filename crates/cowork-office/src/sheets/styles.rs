//! Fonts, fills, borders, and number formats of an .xlsx, for reading and for adding new ones.

use std::sync::Arc;

use super::model::{
    Alignment, Borders, CellFill, Edge, Font, HAlign, LineStyle, NamedStyle, Rgb, Style,
    StyleChange, StyleParts, Theme, VAlign,
};
use super::numfmt::{builtin_format, builtin_id};
use super::xml::{Document, Element};

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// Excel refuses files with more cell formats than this.
const MAX_FORMATS: usize = 65_000;
const FIRST_OWN_FORMAT: u32 = 164;
/// Cell styles with a name that are read.
const MAX_NAMED: usize = 4_000;

const ORDER: &[&str] = &[
    "numFmts",
    "fonts",
    "fills",
    "borders",
    "cellStyleXfs",
    "cellXfs",
    "cellStyles",
    "dxfs",
    "tableStyles",
    "colors",
    "extLst",
];
const FONT_ORDER: &[&str] = &[
    "b",
    "i",
    "strike",
    "condense",
    "extend",
    "outline",
    "shadow",
    "u",
    "vertAlign",
    "sz",
    "color",
    "name",
    "family",
    "charset",
    "scheme",
];

pub fn hex(text: &str) -> Option<Rgb> {
    let text = text.trim().trim_start_matches('#');
    if !text.is_ascii() {
        return None;
    }
    // Eight digits start with the opacity, which spreadsheets do not use.
    let text = if text.len() == 8 { &text[2..] } else { text };
    if text.len() != 6 {
        return None;
    }
    let part = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

pub fn to_hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn to_hsl([r, g, b]: Rgb) -> (f64, f64, f64) {
    let [r, g, b] = [r, g, b].map(|v| f64::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (light, spread) = ((max + min) / 2.0, max - min);
    if spread == 0.0 {
        return (0.0, 0.0, light);
    }
    let saturation = spread / (1.0 - (2.0 * light - 1.0).abs());
    let hue = if max == r {
        ((g - b) / spread).rem_euclid(6.0)
    } else if max == g {
        (b - r) / spread + 2.0
    } else {
        (r - g) / spread + 4.0
    };
    (hue * 60.0, saturation, light)
}

fn from_hsl(hue: f64, saturation: f64, light: f64) -> Rgb {
    let chroma = (1.0 - (2.0 * light - 1.0).abs()) * saturation;
    let x = chroma * (1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs());
    let base = light - chroma / 2.0;
    let (r, g, b) = match (hue / 60.0) as u32 % 6 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    [r, g, b].map(|v| ((v + base) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Makes a color lighter above zero and darker below, as Excel's theme shades do.
pub fn tint(color: Rgb, amount: f64) -> Rgb {
    if amount == 0.0 || !amount.is_finite() {
        return color;
    }
    let (hue, saturation, light) = to_hsl(color);
    let light = if amount < 0.0 {
        light * (1.0 + amount.max(-1.0))
    } else {
        light + (1.0 - light) * amount.min(1.0)
    };
    from_hsl(hue, saturation, light)
}

/// The colors a workbook can refer to by number.
#[derive(Debug, Clone, Default)]
pub struct Palette {
    pub theme: Theme,
    indexed: Vec<Rgb>,
}

impl Palette {
    pub fn indexed(&self, index: usize) -> Option<Rgb> {
        match self.indexed.get(index) {
            Some(color) => Some(*color),
            None => crate::xlsx::excel_indexed_color(index).and_then(hex),
        }
    }

    /// The color an element such as `<color theme="4" tint="0.6"/>` describes. Automatic is none.
    pub fn color(&self, e: &Element) -> Option<Rgb> {
        let base = if let Some(rgb) = e.attr("rgb") {
            hex(&rgb)
        } else if let Some(theme) = e.index("theme") {
            self.theme.colors.get(theme).copied()
        } else {
            self.indexed(e.index("indexed")?)
        };
        Some(tint(base?, e.number("tint").unwrap_or(0.0)))
    }

    /// A DrawingML color: the first color element inside `e`, with its changes applied.
    pub fn drawing_color(&self, e: &Element) -> Option<Rgb> {
        let (source, base) = e.elements().find_map(|c| {
            let base = match c.local() {
                "srgbClr" => hex(&c.attr("val")?)?,
                "sysClr" => hex(&c.attr("lastClr")?)?,
                "schemeClr" => {
                    let index = match c.attr("val")?.as_str() {
                        "bg1" | "lt1" => 0,
                        "tx1" | "dk1" | "phClr" => 1,
                        "bg2" | "lt2" => 2,
                        "tx2" | "dk2" => 3,
                        "hlink" => 10,
                        "folHlink" => 11,
                        accent => accent.strip_prefix("accent")?.parse::<usize>().ok()? + 3,
                    };
                    *self.theme.colors.get(index)?
                }
                "prstClr" => named_color(&c.attr("val")?)?,
                _ => return None,
            };
            Some((c, base))
        })?;
        let mut color = base;
        for change in source.elements() {
            let amount = change.number("val").unwrap_or(100_000.0) / 100_000.0;
            let (hue, saturation, light) = to_hsl(color);
            color = match change.local() {
                "lumMod" => from_hsl(hue, saturation, (light * amount).clamp(0.0, 1.0)),
                "lumOff" => from_hsl(hue, saturation, (light + amount).clamp(0.0, 1.0)),
                "satMod" => from_hsl(hue, (saturation * amount).clamp(0.0, 1.0), light),
                "shade" => color.map(|v| (f64::from(v) * amount).round() as u8),
                "tint" => color.map(|v| (255.0 - (255.0 - f64::from(v)) * amount).round() as u8),
                _ => color,
            };
        }
        Some(color)
    }
}

fn named_color(name: &str) -> Option<Rgb> {
    Some(match name {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "green" => [0, 128, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "gray" | "grey" => [128, 128, 128],
        "orange" => [255, 165, 0],
        "purple" => [128, 0, 128],
        _ => return None,
    })
}

pub fn read_theme(doc: &Document) -> Theme {
    let mut theme = Theme::default();
    let Some(elements) = doc.root.child("themeElements") else {
        return theme;
    };
    if let Some(scheme) = elements.child("clrScheme") {
        const NAMES: [&str; 12] = [
            "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
            "accent6", "hlink", "folHlink",
        ];
        let plain = Palette::default();
        for (color, name) in theme.colors.iter_mut().zip(NAMES) {
            if let Some(found) = scheme.child(name).and_then(|e| plain.drawing_color(e)) {
                *color = found;
            }
        }
    }
    let font = |kind: &str| -> Option<Arc<str>> {
        let face = elements
            .path(&["fontScheme", kind, "latin"])?
            .attr("typeface")?;
        (!face.is_empty()).then(|| face.into())
    };
    if let Some(name) = font("majorFont") {
        theme.major_font = name;
    }
    if let Some(name) = font("minorFont") {
        theme.minor_font = name;
    }
    theme
}

/// Values that are set, removed, or left alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Change<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StylePatch {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub font: Option<String>,
    pub size: Option<f64>,
    pub color: Change<Rgb>,
    pub fill: Change<Rgb>,
    pub number_format: Option<String>,
    pub horizontal: Option<HAlign>,
    pub vertical: Option<VAlign>,
    pub wrap: Option<bool>,
    pub shrink: Option<bool>,
    pub indent: Option<u8>,
    pub rotation: Option<i16>,
    /// Above zero for letters above the line, below for those under it.
    pub script: Option<i8>,
    pub locked: Option<bool>,
    pub hides_formula: Option<bool>,
    /// Lines or dots over the fill, and their color.
    pub pattern: Option<(String, Rgb)>,
    /// Degrees, and colors at the same distance from each other.
    pub gradient: Option<(f64, Vec<Rgb>)>,
    pub left: Change<Edge>,
    pub right: Change<Edge>,
    pub top: Change<Edge>,
    pub bottom: Change<Edge>,
}

/// Lines and dots that can lie over a fill, by their names in the file.
pub const PATTERNS: [&str; 17] = [
    "gray0625",
    "gray125",
    "lightGray",
    "mediumGray",
    "darkGray",
    "lightHorizontal",
    "lightVertical",
    "lightDown",
    "lightUp",
    "lightGrid",
    "lightTrellis",
    "darkHorizontal",
    "darkVertical",
    "darkDown",
    "darkUp",
    "darkGrid",
    "darkTrellis",
];

/// How much of a cell the lines or dots of a pattern cover.
fn share_of(pattern: &str) -> f64 {
    match pattern {
        "darkGray" => 0.75,
        "mediumGray" => 0.5,
        "gray125" => 0.125,
        "gray0625" => 0.0625,
        other if other.starts_with("dark") => 0.5,
        _ => 0.25,
    }
}

/// Patterns are drawn as the even mix of their two colors.
fn mixed(share: f64, front: Option<Rgb>, back: Option<Rgb>) -> Rgb {
    let (front, back) = (front.unwrap_or([0; 3]), back.unwrap_or([255; 3]));
    std::array::from_fn(|i| {
        (f64::from(front[i]) * share + f64::from(back[i]) * (1.0 - share)).round() as u8
    })
}

impl StylePatch {
    /// The fill of a cell that had another one.
    pub fn filled(&self, old: Option<&CellFill>) -> Option<CellFill> {
        if let Some((angle, colors)) = &self.gradient {
            let last = colors.len().saturating_sub(1).max(1) as f32;
            let stops = colors.iter().enumerate();
            let stops = stops.map(|(i, color)| (i as f32 / last, *color)).collect();
            return Some(CellFill::Gradient(*angle as f32, stops));
        }
        let plain = match self.fill {
            Change::Keep => old.cloned(),
            Change::Clear => None,
            Change::Set(color) => Some(CellFill::Solid(color)),
        };
        let Some((pattern, front)) = &self.pattern else {
            return plain;
        };
        let back = plain.as_ref().and_then(CellFill::color);
        let color = mixed(share_of(pattern), Some(*front), back);
        Some(CellFill::Solid(color))
    }
}

/// The styles part. New formats are added at the end, so the ones in use keep their number.
#[derive(Debug, Clone)]
pub struct StyleSheet {
    pub doc: Document,
    pub palette: Palette,
    pub changed: bool,
}

impl StyleSheet {
    pub fn new(doc: Document, theme: Theme) -> Self {
        let mut palette = Palette {
            theme,
            indexed: Vec::new(),
        };
        if let Some(colors) = doc.root.path(&["colors", "indexedColors"]) {
            palette.indexed = colors
                .all("rgbColor")
                .take(256)
                .map(|e| e.attr("rgb").and_then(|c| hex(&c)).unwrap_or_default())
                .collect();
        }
        Self {
            doc,
            palette,
            changed: false,
        }
    }

    /// The styles of a workbook that has none.
    pub fn blank(theme: Theme) -> Self {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="{MAIN}"><fonts count="1"><font><sz val="11"/><color theme="1"/><name val="{}"/><family val="2"/><scheme val="minor"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles><dxfs count="0"/></styleSheet>"#,
            super::xml::escape(&theme.minor_font)
        );
        let doc = Document::parse(&xml).unwrap_or_default();
        Self {
            changed: true,
            ..Self::new(doc, theme)
        }
    }

    /// The number format of a cell style.
    pub fn format_of(&self, style: u32) -> Arc<str> {
        let formats = self.doc.root.child("cellXfs");
        let id = formats
            .and_then(|f| f.elements().nth(style as usize))
            .and_then(|xf| xf.index("numFmtId"));
        self.number_format(id.unwrap_or(0) as u32)
    }

    pub fn number_format(&self, id: u32) -> Arc<str> {
        let own = self.doc.root.child("numFmts").and_then(|formats| {
            let id = id.to_string();
            formats
                .all("numFmt")
                .find(|f| f.attr("numFmtId").as_deref() == Some(&id))
                .and_then(|f| f.attr("formatCode"))
        });
        own.map(Arc::from)
            .unwrap_or_else(|| builtin_format(id).unwrap_or("General").into())
    }

    pub fn read_font(&self, e: &Element) -> Font {
        let on = |name: &str| e.child(name).is_some_and(|c| c.flag("val", true));
        let theme = &self.palette.theme;
        let scheme = e.child_val("scheme");
        let name: Arc<str> = match scheme.as_deref() {
            // A theme font follows the theme, not the name stored next to it.
            Some("minor") => theme.minor_font.clone(),
            Some("major") => theme.major_font.clone(),
            _ => e
                .child_val("name")
                .or_else(|| e.child_val("rFont"))
                .map_or_else(|| "Calibri".into(), Arc::from),
        };
        let size = e.child("sz").and_then(|c| c.number("val")).unwrap_or(11.0);
        Font {
            name,
            size: size.clamp(1.0, 409.0) as f32,
            bold: on("b"),
            italic: on("i"),
            underline: e
                .child("u")
                .is_some_and(|c| c.attr("val").as_deref() != Some("none")),
            strike: on("strike"),
            script: match e.child_val("vertAlign").as_deref() {
                Some("superscript") => 1,
                Some("subscript") => -1,
                _ => 0,
            },
            color: e.child("color").and_then(|c| self.palette.color(c)),
        }
    }

    /// `for_change` reads the fills of conditional formats, which name a solid color as background.
    fn read_fill(&self, e: &Element, for_change: bool) -> Option<CellFill> {
        if let Some(gradient) = e.child("gradientFill") {
            let stops: Vec<(f32, Rgb)> = gradient
                .all("stop")
                .take(16)
                .filter_map(|stop| {
                    let color = self.palette.color(stop.child("color")?)?;
                    Some((stop.number("position")?.clamp(0.0, 1.0) as f32, color))
                })
                .collect();
            let degree = gradient.number("degree").unwrap_or(0.0) as f32;
            return (!stops.is_empty()).then_some(CellFill::Gradient(degree, stops));
        }
        let pattern = e.child("patternFill")?;
        let color = |name: &str| pattern.child(name).and_then(|c| self.palette.color(c));
        let kind = pattern.attr("patternType");
        let (front, back) = (color("fgColor"), color("bgColor"));
        let share = match kind.as_deref() {
            None if for_change => return back.or(front).map(CellFill::Solid),
            None | Some("none") => return None,
            Some("solid") if for_change => return back.or(front).map(CellFill::Solid),
            Some("solid") => return front.map(CellFill::Solid),
            Some(other) => share_of(other),
        };
        Some(CellFill::Solid(mixed(share, front, back)))
    }

    fn read_borders(&self, e: &Element) -> Borders {
        let edge = |names: &[&str]| {
            let side = names.iter().find_map(|n| e.child(n))?;
            Some(Edge {
                style: LineStyle::parse(&side.attr("style")?)?,
                color: side
                    .child("color")
                    .and_then(|c| self.palette.color(c))
                    .unwrap_or_default(),
            })
        };
        let diagonal = edge(&["diagonal"]);
        Borders {
            left: edge(&["left", "start"]),
            right: edge(&["right", "end"]),
            top: edge(&["top"]),
            bottom: edge(&["bottom"]),
            diagonal_up: diagonal.filter(|_| e.flag("diagonalUp", false)),
            diagonal_down: diagonal.filter(|_| e.flag("diagonalDown", false)),
        }
    }

    fn read_alignment(e: &Element) -> Alignment {
        let rotation = e.index("textRotation").unwrap_or(0) as i16;
        Alignment {
            horizontal: match e.attr("horizontal").as_deref() {
                Some("left") => HAlign::Left,
                Some("center") => HAlign::Center,
                Some("right") => HAlign::Right,
                Some("fill") => HAlign::Fill,
                Some("justify" | "distributed") => HAlign::Justify,
                Some("centerContinuous") => HAlign::CenterAcross,
                _ => HAlign::General,
            },
            vertical: match e.attr("vertical").as_deref() {
                Some("top") => VAlign::Top,
                Some("center" | "justify" | "distributed") => VAlign::Center,
                _ => VAlign::Bottom,
            },
            wrap: e.flag("wrapText", false),
            shrink: e.flag("shrinkToFit", false),
            indent: e.index("indent").unwrap_or(0).min(250) as u8,
            // Numbers past 90 turn the text the other way.
            rotation: if (91..=180).contains(&rotation) {
                90 - rotation
            } else {
                rotation
            },
        }
    }

    /// The styles cells refer to by number.
    pub fn cell_styles(&self) -> Vec<Style> {
        let mut styles = self.read_formats("cellXfs");
        if styles.is_empty() {
            styles.push(Style::default());
        }
        styles
    }

    /// The cell styles that people choose by their name.
    pub fn named_styles(&self) -> Vec<NamedStyle> {
        let root = &self.doc.root;
        let Some(names) = root.child("cellStyles") else {
            return Vec::new();
        };
        let styles = self.read_formats("cellStyleXfs");
        let formats: Vec<&Element> = root
            .child("cellStyleXfs")
            .map(|e| e.all("xf").collect())
            .unwrap_or_default();
        let read = |e: &Element| {
            let at = e.index("xfId")?;
            let has = |name: &str| formats.get(at).is_some_and(|xf| xf.flag(name, true));
            Some(NamedStyle {
                name: e.attr("name")?,
                style: styles.get(at)?.clone(),
                has: StyleParts {
                    number: has("applyNumberFormat"),
                    font: has("applyFont"),
                    fill: has("applyFill"),
                    border: has("applyBorder"),
                    alignment: has("applyAlignment"),
                },
            })
        };
        let names = names.all("cellStyle").take(MAX_NAMED);
        names.filter_map(read).collect()
    }

    /// The formats of a list of the file, with everything that they refer to.
    fn read_formats(&self, name: &str) -> Vec<Style> {
        let root = &self.doc.root;
        let list = |name: &str, item: &'static str| -> Vec<&Element> {
            root.child(name)
                .map(|e| e.all(item).collect())
                .unwrap_or_default()
        };
        let fonts: Vec<Font> = list("fonts", "font")
            .into_iter()
            .map(|e| self.read_font(e))
            .collect();
        let fills: Vec<_> = list("fills", "fill")
            .into_iter()
            .map(|e| self.read_fill(e, false))
            .collect();
        let borders: Vec<_> = list("borders", "border")
            .into_iter()
            .map(|e| self.read_borders(e))
            .collect();
        let mut formats = std::collections::HashMap::new();
        let mut names = std::collections::HashMap::new();
        for e in list("cellStyles", "cellStyle").into_iter().take(MAX_NAMED) {
            if let (Some(at), Some(name)) = (e.index("xfId"), e.attr("name"))
                && name != "Normal"
            {
                names.entry(at).or_insert_with(|| Arc::<str>::from(name));
            }
        }
        list(name, "xf")
            .into_iter()
            .take(MAX_FORMATS)
            .map(|xf| {
                let id = xf.index("numFmtId").unwrap_or(0) as u32;
                let index = |name: &str| xf.index(name).unwrap_or(0);
                Style {
                    font: fonts.get(index("fontId")).cloned().unwrap_or_default(),
                    fill: fills.get(index("fillId")).cloned().flatten(),
                    borders: borders.get(index("borderId")).copied().unwrap_or_default(),
                    align: xf
                        .child("alignment")
                        .map(Self::read_alignment)
                        .unwrap_or_default(),
                    number_format: formats
                        .entry(id)
                        .or_insert_with(|| self.number_format(id))
                        .clone(),
                    unlocked: !(xf.child("protection")).is_none_or(|p| p.flag("locked", true)),
                    hides_formula: (xf.child("protection"))
                        .is_some_and(|p| p.flag("hidden", false)),
                    cell_style: xf.index("xfId").and_then(|at| names.get(&at).cloned()),
                }
            })
            .collect()
    }

    fn read_change(&self, e: &Element) -> StyleChange {
        let font = e.child("font");
        let toggle = |name: &str| {
            font.and_then(|f| f.child(name))
                .map(|c| c.flag("val", true))
        };
        StyleChange {
            bold: toggle("b"),
            italic: toggle("i"),
            underline: font
                .and_then(|f| f.child("u"))
                .map(|c| c.attr("val").as_deref() != Some("none")),
            strike: toggle("strike"),
            color: font
                .and_then(|f| f.child("color"))
                .and_then(|c| self.palette.color(c)),
            fill: e.child("fill").and_then(|f| self.read_fill(f, true)),
            borders: e
                .child("border")
                .map(|b| self.read_borders(b))
                .unwrap_or_default(),
            number_format: e
                .child("numFmt")
                .and_then(|n| n.attr("formatCode"))
                .map(Arc::from),
        }
    }

    /// The style changes of conditional formats, by number.
    pub fn changes(&self) -> Vec<StyleChange> {
        let dxfs = self.doc.root.child("dxfs");
        dxfs.map(|d| d.all("dxf").map(|e| self.read_change(e)).collect())
            .unwrap_or_default()
    }

    fn list_mut(&mut self, name: &str) -> &mut Element {
        self.changed = true;
        self.doc.root.ensure_ordered(name, ORDER)
    }

    /// Adds an item to a list, or finds the one that is the same.
    fn add(&mut self, list: &str, item: Element) -> usize {
        let list = self.list_mut(list);
        if let Some(at) = list.elements().position(|e| *e == item) {
            return at;
        }
        list.push(item);
        let count = list.elements().count();
        list.set_attr("count", &count.to_string());
        count - 1
    }

    fn element(&self, name: &str) -> Element {
        Element::new(format!("{}{name}", self.doc.root.prefix()))
    }

    fn color_element(&self, color: Rgb) -> Element {
        self.element("color")
            .with("rgb", format!("FF{}", &to_hex(color)[1..]))
    }

    pub fn format_id(&mut self, code: &str) -> u32 {
        if let Some(id) = builtin_id(code) {
            return id;
        }
        let formats = self.list_mut("numFmts");
        let known = formats
            .elements()
            .find(|f| f.attr("formatCode").as_deref() == Some(code))
            .and_then(|f| f.index("numFmtId"));
        if let Some(id) = known {
            return id as u32;
        }
        let last = formats
            .elements()
            .filter_map(|f| f.index("numFmtId"))
            .max()
            .unwrap_or(0) as u32;
        let id = (last + 1).max(FIRST_OWN_FORMAT);
        let item = self
            .element("numFmt")
            .with("numFmtId", id)
            .with("formatCode", code);
        self.add("numFmts", item);
        id
    }

    /// The look of a stretch of text, which starts as its own or as that of its cell.
    pub fn run_font(&self, style: u32, own: Option<Element>, patch: &StylePatch) -> Element {
        let list = |name: &str, index: usize| {
            let list = self.doc.root.child(name)?;
            list.elements().nth(index).cloned()
        };
        let cell = || {
            let xf = list("cellXfs", style as usize)?;
            list("fonts", xf.index("fontId").unwrap_or(0))
        };
        let mut font = own.or_else(cell).unwrap_or_default();
        // Runs have another word for the name of the font.
        let rename = |font: &mut Element, from: &str, to: &str| {
            for e in font.elements_mut().filter(|e| e.local() == from) {
                e.name = to.to_owned();
            }
        };
        rename(&mut font, "rFont", "name");
        self.edit_font(&mut font, patch);
        rename(&mut font, "name", "rFont");
        font.name = "rPr".to_owned();
        font
    }

    fn edit_font(&self, font: &mut Element, patch: &StylePatch) {
        let mut toggle = |name: &str, value: Option<bool>| match value {
            Some(true) => {
                font.ensure_ordered(name, FONT_ORDER).remove_attr("val");
            }
            Some(false) => font.remove_all(name),
            None => {}
        };
        toggle("b", patch.bold);
        toggle("i", patch.italic);
        toggle("u", patch.underline);
        toggle("strike", patch.strike);
        if let Some(size) = patch.size {
            font.ensure_ordered("sz", FONT_ORDER)
                .set_attr("val", &size.to_string());
        }
        if let Some(name) = &patch.font {
            font.ensure_ordered("name", FONT_ORDER)
                .set_attr("val", name);
            // These describe the old font.
            for other in ["scheme", "family", "charset"] {
                font.remove_all(other);
            }
        }
        match patch.script {
            None => {}
            Some(0) => font.remove_all("vertAlign"),
            Some(script) => {
                let name = if script > 0 {
                    "superscript"
                } else {
                    "subscript"
                };
                font.ensure_ordered("vertAlign", FONT_ORDER)
                    .set_attr("val", name);
            }
        }
        match patch.color {
            Change::Keep => {}
            Change::Clear => font.remove_all("color"),
            Change::Set(color) => {
                font.remove_all("color");
                font.insert_ordered(self.color_element(color), FONT_ORDER);
            }
        }
    }

    fn edit_border(&self, border: &mut Element, patch: &StylePatch) {
        const SIDES: &[&str] = &[
            "start",
            "left",
            "end",
            "right",
            "top",
            "bottom",
            "diagonal",
            "vertical",
            "horizontal",
        ];
        for (name, change) in [
            ("left", &patch.left),
            ("right", &patch.right),
            ("top", &patch.top),
            ("bottom", &patch.bottom),
        ] {
            let edge = match change {
                Change::Keep => continue,
                Change::Clear => None,
                Change::Set(edge) => Some(edge),
            };
            border.remove_all(name);
            let mut side = self.element(name);
            if let Some(edge) = edge {
                let style = LineStyle::NAMES.iter().find(|n| n.1 == edge.style);
                side.set_attr("style", style.map_or("thin", |n| n.0));
                side.push(self.color_element(edge.color));
            }
            border.insert_ordered(side, SIDES);
        }
    }

    fn solid_fill(&self, color: Rgb) -> Element {
        let rgb = format!("FF{}", &to_hex(color)[1..]);
        self.element("fill").with_child(
            self.element("patternFill")
                .with("patternType", "solid")
                .with_child(self.element("fgColor").with("rgb", rgb))
                .with_child(self.element("bgColor").with("indexed", 64)),
        )
    }

    /// The element of a gradient or a pattern, when the changes ask for one.
    fn special_fill(&self, patch: &StylePatch, old: Option<CellFill>) -> Option<Element> {
        let rgb = |color: Rgb| format!("FF{}", &to_hex(color)[1..]);
        if patch.gradient.is_some() {
            let Some(CellFill::Gradient(angle, stops)) = patch.filled(None) else {
                return None;
            };
            let mut gradient = self.element("gradientFill").with("degree", angle);
            for (place, color) in stops {
                let color = self.element("color").with("rgb", rgb(color));
                gradient.push(
                    self.element("stop")
                        .with("position", place)
                        .with_child(color),
                );
            }
            return Some(self.element("fill").with_child(gradient));
        }
        let (kind, front) = patch.pattern.as_ref()?;
        let back = match patch.fill {
            Change::Keep => old.as_ref().and_then(CellFill::color),
            Change::Clear => None,
            Change::Set(color) => Some(color),
        };
        let mut pattern = self
            .element("patternFill")
            .with("patternType", kind)
            .with_child(self.element("fgColor").with("rgb", rgb(*front)));
        if let Some(back) = back {
            pattern.push(self.element("bgColor").with("rgb", rgb(back)));
        }
        Some(self.element("fill").with_child(pattern))
    }

    /// The first two fills are fixed: none and a gray pattern.
    fn add_fill(&mut self, fill: Element) -> usize {
        if self.doc.root.child("fills").is_none() {
            for kind in ["none", "gray125"] {
                let pattern = self.element("patternFill").with("patternType", kind);
                let fill = self.element("fill").with_child(pattern);
                self.add("fills", fill);
            }
        }
        self.add("fills", fill)
    }

    /// The number of the style that is `base` with the changes.
    pub fn patched(&mut self, base: u32, patch: &StylePatch) -> Result<u32, String> {
        let nth = |sheet: &Self, list: &str, index: usize| {
            sheet
                .doc
                .root
                .child(list)
                .and_then(|l| l.elements().nth(index))
                .cloned()
        };
        let mut xf = nth(self, "cellXfs", base as usize).unwrap_or_else(|| {
            self.element("xf")
                .with("numFmtId", 0)
                .with("fontId", 0)
                .with("fillId", 0)
                .with("borderId", 0)
                .with("xfId", 0)
        });
        let edits_font = patch.bold.is_some()
            || patch.italic.is_some()
            || patch.underline.is_some()
            || patch.strike.is_some()
            || patch.font.is_some()
            || patch.size.is_some()
            || patch.script.is_some()
            || patch.color != Change::Keep;
        if edits_font {
            let old = xf.index("fontId").unwrap_or(0);
            let mut font = nth(self, "fonts", old).unwrap_or_else(|| self.element("font"));
            self.edit_font(&mut font, patch);
            let id = self.add("fonts", font);
            xf.set_attr("fontId", &id.to_string());
            xf.set_attr("applyFont", "1");
        }
        let old_fill = nth(self, "fills", xf.index("fillId").unwrap_or(0));
        let old_fill = old_fill.and_then(|e| self.read_fill(&e, false));
        let new_fill = match (self.special_fill(patch, old_fill), &patch.fill) {
            (Some(fill), _) => Some(self.add_fill(fill)),
            (None, Change::Keep) => None,
            (None, Change::Clear) => Some(0),
            (None, Change::Set(color)) => Some(self.add_fill(self.solid_fill(*color))),
        };
        if let Some(id) = new_fill {
            xf.set_attr("fillId", &id.to_string());
            xf.set_attr("applyFill", "1");
        }
        let edits_border = [&patch.left, &patch.right, &patch.top, &patch.bottom]
            .iter()
            .any(|c| **c != Change::Keep);
        if edits_border {
            let old = xf.index("borderId").unwrap_or(0);
            let mut border = nth(self, "borders", old).unwrap_or_else(|| self.element("border"));
            self.edit_border(&mut border, patch);
            let id = self.add("borders", border);
            xf.set_attr("borderId", &id.to_string());
            xf.set_attr("applyBorder", "1");
        }
        if let Some(code) = &patch.number_format {
            let id = self.format_id(code);
            xf.set_attr("numFmtId", &id.to_string());
            xf.set_attr("applyNumberFormat", "1");
        }
        self.edit_alignment(&mut xf, patch);
        self.edit_protection(&mut xf, patch);
        let id = self.add("cellXfs", xf);
        if id >= MAX_FORMATS {
            return Err("The workbook has too many different cell formats.".into());
        }
        Ok(id as u32)
    }

    /// The number of the style that also shows the button of a pivot field, or no longer does.
    pub fn with_pivot_button(&mut self, base: u32, has: bool) -> u32 {
        let formats = self.doc.root.child("cellXfs");
        let known = formats
            .and_then(|f| f.elements().nth(base as usize))
            .cloned();
        let Some(mut xf) = known else { return base };
        if xf.flag("pivotButton", false) == has {
            return base;
        }
        if has {
            xf.set_attr("pivotButton", "1");
        } else {
            xf.remove_attr("pivotButton");
        }
        self.add("cellXfs", xf) as u32
    }

    fn edit_protection(&self, xf: &mut Element, patch: &StylePatch) {
        if patch.locked.is_none() && patch.hides_formula.is_none() {
            return;
        }
        let own = xf.ensure_ordered("protection", &["alignment", "protection", "extLst"]);
        match patch.locked {
            Some(false) => own.set_attr("locked", "0"),
            Some(true) => own.remove_attr("locked"),
            None => {}
        }
        match patch.hides_formula {
            Some(true) => own.set_attr("hidden", "1"),
            Some(false) => own.remove_attr("hidden"),
            None => {}
        }
        if own.attrs().next().is_none() {
            xf.remove_all("protection");
        }
        xf.set_attr("applyProtection", "1");
    }

    fn edit_alignment(&self, xf: &mut Element, patch: &StylePatch) {
        let mut set: Vec<(&str, Option<String>)> = Vec::new();
        if let Some(horizontal) = patch.horizontal {
            let name = match horizontal {
                HAlign::General => None,
                HAlign::Left => Some("left"),
                HAlign::Center => Some("center"),
                HAlign::Right => Some("right"),
                HAlign::Fill => Some("fill"),
                HAlign::Justify => Some("justify"),
                HAlign::CenterAcross => Some("centerContinuous"),
            };
            set.push(("horizontal", name.map(str::to_owned)));
        }
        if let Some(vertical) = patch.vertical {
            let name = match vertical {
                VAlign::Top => Some("top"),
                VAlign::Center => Some("center"),
                VAlign::Bottom => None,
            };
            set.push(("vertical", name.map(str::to_owned)));
        }
        let flag = |value: bool| value.then(|| "1".to_owned());
        if let Some(wrap) = patch.wrap {
            set.push(("wrapText", flag(wrap)));
        }
        if let Some(shrink) = patch.shrink {
            set.push(("shrinkToFit", flag(shrink)));
        }
        if let Some(indent) = patch.indent {
            set.push(("indent", (indent > 0).then(|| indent.to_string())));
        }
        if let Some(rotation) = patch.rotation {
            let stored = if (-90..0).contains(&rotation) {
                90 - rotation
            } else {
                rotation
            };
            set.push(("textRotation", (stored != 0).then(|| stored.to_string())));
        }
        if set.is_empty() {
            return;
        }
        let alignment = xf.ensure_ordered("alignment", &["alignment", "protection", "extLst"]);
        for (name, value) in set {
            match value {
                Some(value) => alignment.set_attr(name, &value),
                None => alignment.remove_attr(name),
            }
        }
        if alignment.attrs().next().is_none() {
            xf.remove_all("alignment");
        }
        xf.set_attr("applyAlignment", "1");
    }

    /// The color that a filter looks for, by the number of the look that has it.
    pub fn filter_color(&self, id: usize, is_fill: bool) -> Option<Rgb> {
        let look = self.doc.root.child("dxfs")?.all("dxf").nth(id)?;
        if !is_fill {
            return self.palette.color(look.path(&["font", "color"])?);
        }
        let pattern = look.path(&["fill", "patternFill"])?;
        let color = |name: &str| pattern.child(name).and_then(|c| self.palette.color(c));
        // The color of the cells is in front here, unlike in conditional formats.
        color("fgColor").or_else(|| color("bgColor"))
    }

    pub fn add_filter_color(&mut self, color: Option<Rgb>, is_fill: bool) -> usize {
        let mut look = self.element("dxf");
        let part = match (color, is_fill) {
            (Some(color), true) => {
                let rgb = format!("FF{}", &to_hex(color)[1..]);
                let pattern = self.element("patternFill").with("patternType", "solid");
                let color = |name: &str| self.element(name).with("rgb", &rgb);
                let pattern = pattern.with_child(color("fgColor"));
                self.element("fill")
                    .with_child(pattern.with_child(color("bgColor")))
            }
            (None, true) => {
                let pattern = self.element("patternFill").with("patternType", "none");
                self.element("fill").with_child(pattern)
            }
            (color, false) => {
                let color = self.color_element(color.unwrap_or_default());
                self.element("font").with_child(color)
            }
        };
        look.push(part);
        self.add("dxfs", look)
    }

    /// Adds the look of a conditional format and returns its number.
    pub fn add_change(&mut self, patch: &StylePatch) -> u32 {
        let mut dxf = self.element("dxf");
        let mut font = self.element("font");
        self.edit_font(&mut font, patch);
        // Turning something off has to be said, or the cell's own setting stays.
        for (name, value) in [
            ("b", patch.bold),
            ("i", patch.italic),
            ("strike", patch.strike),
        ] {
            if value == Some(false) {
                font.ensure_ordered(name, FONT_ORDER).set_attr("val", "0");
            }
        }
        if !font.children.is_empty() {
            dxf.push(font);
        }
        if let Some(code) = &patch.number_format {
            let id = self.format_id(code);
            dxf.push(
                self.element("numFmt")
                    .with("numFmtId", id)
                    .with("formatCode", code),
            );
        }
        if let Change::Set(color) = patch.fill {
            let back = self
                .element("bgColor")
                .with("rgb", format!("FF{}", &to_hex(color)[1..]));
            dxf.push(
                self.element("fill")
                    .with_child(self.element("patternFill").with_child(back)),
            );
        }
        let mut border = self.element("border");
        self.edit_border(&mut border, patch);
        if !border.children.is_empty() {
            dxf.push(border);
        }
        self.add("dxfs", dxf) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_shades_match_excel() {
        // The shades Excel shows for accent 1 of the 2013 theme.
        let blue = [0x44, 0x72, 0xC4];
        assert_eq!(to_hex(tint(blue, 0.799_981_688_894_314_4)), "#DAE3F3");
        assert_eq!(to_hex(tint(blue, -0.249_977_111_117_893)), "#2F5597");
        assert_eq!(to_hex(tint([255; 3], -0.149_998_474_074_526_2)), "#D9D9D9");
        assert_eq!(tint([10, 20, 30], f64::NAN), [10, 20, 30]);
        assert_eq!(hex("héé"), None);
    }

    #[test]
    fn new_formats_go_to_the_end_and_are_shared() {
        let mut sheet = StyleSheet::blank(Theme::default());
        let patch = StylePatch {
            bold: Some(true),
            fill: Change::Set([1, 2, 3]),
            number_format: Some("0.000".into()),
            horizontal: Some(HAlign::Center),
            bottom: Change::Set(Edge {
                style: LineStyle::Double,
                color: [9, 9, 9],
            }),
            ..StylePatch::default()
        };
        assert_eq!(sheet.patched(0, &patch), Ok(1));
        assert_eq!(sheet.patched(0, &patch), Ok(1));
        let undo = StylePatch {
            bold: Some(false),
            fill: Change::Clear,
            number_format: Some("General".into()),
            horizontal: Some(HAlign::General),
            bottom: Change::Clear,
            ..StylePatch::default()
        };
        let back = sheet.patched(1, &undo).unwrap() as usize;
        let styles = StyleSheet::new(
            Document::parse(&sheet.doc.to_xml()).unwrap(),
            Theme::default(),
        )
        .cell_styles();
        assert_eq!(styles[back], styles[0]);
        assert!(styles[1].font.bold);
        assert_eq!(styles[1].fill, Some(CellFill::Solid([1, 2, 3])));
        assert_eq!(&*styles[1].number_format, "0.000");
        assert_eq!(styles[1].borders.bottom.unwrap().style, LineStyle::Double);
        assert_eq!(styles[1].align.horizontal, HAlign::Center);
    }

    #[test]
    fn cell_styles_are_read_with_their_names() {
        let text = format!(
            r#"<styleSheet xmlns="{MAIN}"><fonts><font><sz val="11"/></font><font><b/><sz val="20"/></font></fonts><cellStyleXfs><xf fontId="0"/><xf fontId="1" applyFill="0"/></cellStyleXfs><cellXfs><xf fontId="0" xfId="0"/><xf fontId="1" xfId="1"/><xf fontId="1" xfId="9"/></cellXfs><cellStyles><cellStyle name="Normal" xfId="0"/><cellStyle name="Key" xfId="1"/><cellStyle name="Lost" xfId="7"/></cellStyles></styleSheet>"#
        );
        let sheet = StyleSheet::new(Document::parse(&text).unwrap(), Theme::default());
        let named = sheet.named_styles();
        let names: Vec<&str> = named.iter().map(|s| &*s.name).collect();
        assert_eq!(names, ["Normal", "Key"]);
        assert!(named[1].style.font.bold && named[1].has.font && !named[1].has.fill);
        let of_cells = sheet.cell_styles();
        let of_cells: Vec<Option<&str>> =
            of_cells.iter().map(|s| s.cell_style.as_deref()).collect();
        assert_eq!(of_cells, [None, Some("Key"), None]);
    }
}
