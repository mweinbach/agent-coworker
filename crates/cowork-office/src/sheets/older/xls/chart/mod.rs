//! Charts of an .xls as parts of the new workbook.

mod axes;
mod looks;
mod series;

use std::collections::HashMap;
use std::fmt::Write as _;

use super::globals::Globals;
use super::records::{BEGIN as START, EOF, Record, Records};
use crate::sheets::older::book::{Book, CHART_TYPE};
use crate::sheets::older::bytes::{Bytes, packed_number};
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};

const MAX_NODES: usize = 200_000;
const MAX_DEPTH: usize = 32;
/// Points that the new workbook remembers for one chart.
const MAX_POINTS: usize = 200_000;

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#;

/// A record, and those that say more about it.
struct Node<'a> {
    record: Record<'a>,
    children: Vec<Node<'a>>,
}

mod kind {
    pub const CHART: u16 = 0x1002;
    pub const SERIES: u16 = 0x1003;
    pub const DATA_FORMAT: u16 = 0x1006;
    pub const LINE: u16 = 0x1007;
    pub const MARKER: u16 = 0x1009;
    pub const AREA: u16 = 0x100A;
    pub const PIE_FORMAT: u16 = 0x100B;
    pub const ATTACHED_LABEL: u16 = 0x100C;
    pub const SERIES_TEXT: u16 = 0x100D;
    pub const GROUP: u16 = 0x1014;
    pub const LEGEND: u16 = 0x1015;
    pub const BAR: u16 = 0x1017;
    pub const LINES: u16 = 0x1018;
    pub const PIE: u16 = 0x1019;
    pub const AREAS: u16 = 0x101A;
    pub const SCATTER: u16 = 0x101B;
    pub const GROUP_LINE: u16 = 0x101C;
    pub const AXIS: u16 = 0x101D;
    pub const TICK: u16 = 0x101E;
    pub const VALUE_RANGE: u16 = 0x101F;
    pub const CATEGORY_RANGE: u16 = 0x1020;
    pub const AXIS_LINE: u16 = 0x1021;
    pub const DEFAULT_TEXT: u16 = 0x1024;
    pub const TEXT: u16 = 0x1025;
    pub const FONT: u16 = 0x1026;
    pub const LINK: u16 = 0x1027;
    pub const FRAME: u16 = 0x1032;
    pub const BEGIN: u16 = 0x1033;
    pub const END: u16 = 0x1034;
    pub const PLOT_AREA: u16 = 0x1035;
    pub const VIEW_3D: u16 = 0x103A;
    pub const DROP_BAR: u16 = 0x103D;
    pub const RADAR: u16 = 0x103E;
    pub const SURFACE: u16 = 0x103F;
    pub const RADAR_AREA: u16 = 0x1040;
    pub const AXES: u16 = 0x1041;
    pub const SETTINGS: u16 = 0x1044;
    pub const SERIES_GROUP: u16 = 0x1045;
    pub const PARENT: u16 = 0x104A;
    pub const TREND: u16 = 0x104B;
    pub const NUMBER_FORMAT: u16 = 0x104E;
    pub const PLACE: u16 = 0x104F;
    pub const RUNS: u16 = 0x1050;
    pub const SOURCE: u16 = 0x1051;
    pub const ERROR_BAR: u16 = 0x105B;
    pub const SERIES_FORMAT: u16 = 0x105D;
    pub const BAR_SHAPE: u16 = 0x105F;
    pub const PIE_OF_PIE: u16 = 0x1061;
    pub const DATE_AXIS: u16 = 0x1062;
    pub const TABLE: u16 = 0x1063;
    pub const CACHE: u16 = 0x1065;
    pub const FILL: u16 = 0x1066;
    pub const CATEGORY_LABELS: u16 = 0x0856;
    pub const UNITS: u16 = 0x0857;
    pub const LABEL_PARTS: u16 = 0x086B;
    pub const SHAPE_XML: u16 = 0x08A4;
    pub const TEXT_XML: u16 = 0x08A5;
    pub const PLOT_LAYOUT: u16 = 0x08A7;
}

impl<'a> Node<'a> {
    fn bytes(&self) -> Bytes<'a> {
        self.record.bytes()
    }

    fn all(&self, kind: u16) -> impl Iterator<Item = &Node<'a>> {
        self.children.iter().filter(move |n| n.record.kind == kind)
    }

    fn child(&self, kind: u16) -> Option<&Node<'a>> {
        self.all(kind).next()
    }

    /// The two bytes at a place in the record.
    fn u16(&self, at: usize) -> Option<u16> {
        let mut b = self.bytes();
        b.skip(at)?;
        b.u16()
    }
}

/// Reads the records of a chart, and the values it remembers, up to its end.
fn read_nodes<'a>(records: &mut Records<'a>) -> (Vec<Node<'a>>, Cache, bool) {
    let mut open: Vec<Vec<Node<'a>>> = vec![Vec::new()];
    let mut cache = Cache::default();
    let mut left = MAX_NODES;
    let mut depth = 0;
    let mut too_deep = 0;
    let mut has_shapes = false;
    for record in records.by_ref() {
        match record.kind {
            START => depth += 1,
            EOF if depth == 0 => break,
            EOF => depth -= 1,
            _ if depth > 0 => {}
            kind::BEGIN if open.len() < MAX_DEPTH => open.push(Vec::new()),
            kind::BEGIN => too_deep += 1,
            kind::END if too_deep > 0 => too_deep -= 1,
            kind::END => {
                if open.len() > 1
                    && let Some(children) = open.pop()
                    && let Some(parent) = open.last_mut().and_then(|l| l.last_mut())
                {
                    parent.children = children;
                }
            }
            0x5D => has_shapes = true,
            _ => {
                cache.read(record);
                let Some(less) = left.checked_sub(1) else {
                    break;
                };
                left = less;
                if let Some(list) = open.last_mut() {
                    list.push(Node {
                        record,
                        children: Vec::new(),
                    });
                }
            }
        }
    }
    // Lists that a damaged file leaves open still belong to the record before them.
    while open.len() > 1 {
        let children = open.pop().unwrap_or_default();
        if let Some(parent) = open.last_mut().and_then(|l| l.last_mut()) {
            parent.children = children;
        }
    }
    (open.pop().unwrap_or_default(), cache, has_shapes)
}

enum Value {
    Number(f64),
    Text(String),
}

/// The values that the chart had when the file was saved, by kind, series, and point.
#[derive(Default)]
struct Cache {
    kind: u16,
    values: HashMap<(u16, u16), Vec<(u16, Value)>>,
    count: usize,
}

impl Cache {
    fn read(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        if record.kind == kind::CACHE {
            self.kind = b.u16()?;
            return Some(());
        }
        if self.kind == 0 || self.count >= MAX_POINTS {
            return None;
        }
        let value = match record.kind {
            0x0203 | 0x027E | 0x0204 => {
                let place = (b.u16()?, b.u16()?);
                b.skip(2)?;
                let value = match record.kind {
                    0x0203 => Value::Number(b.f64()?),
                    0x027E => Value::Number(packed_number(b.u32()?)),
                    _ => Value::Text(b.long_text()?),
                };
                (place, value)
            }
            _ => return None,
        };
        let ((point, series), value) = value;
        self.count += 1;
        self.values
            .entry((self.kind, series))
            .or_default()
            .push((point, value));
        Some(())
    }
}

struct Writer<'w, 'a> {
    globals: &'w Globals,
    /// Set when a fill has a picture, which the new chart does not get.
    lost_picture: std::cell::Cell<bool>,
    chart: &'w Node<'a>,
    cache: &'w Cache,
    /// The font of all text that has none of its own.
    font: Option<u16>,
}

/// An element that only has a value.
fn value(name: &str, value: impl std::fmt::Display) -> String {
    format!(r#"<c:{name} val="{value}"/>"#)
}

fn flag(name: &str, on: bool) -> String {
    value(name, u8::from(on))
}

/// Reads the chart that starts at a place of the stream, and returns the name of its new part.
pub fn add(stream: &[u8], place: usize, globals: &Globals, book: &mut Book) -> Option<String> {
    let mut records = Records::at(stream, place);
    records.next().filter(|r| r.kind == START)?;
    let (nodes, cache, has_shapes) = read_nodes(&mut records);
    let chart = nodes.iter().find(|n| n.record.kind == kind::CHART)?;
    if has_shapes {
        book.note("Shapes that were drawn inside of charts are left out.");
    }
    let mut writer = Writer {
        globals,
        lost_picture: false.into(),
        chart,
        cache: &cache,
        font: None,
    };
    writer.font = writer.usual_font();
    let xml = writer.write();
    if writer.lost_picture.get() {
        book.note("Pictures that fill parts of charts are left out.");
    }
    let part = book.part_name("xl/charts/chart", "xml");
    book.add_part(&part, CHART_TYPE, xml);
    Some(part)
}

impl<'a> Writer<'_, 'a> {
    /// The font that the chart gives to text without its own. The last one counts.
    fn usual_font(&self) -> Option<u16> {
        let mut font = None;
        let mut is_usual = false;
        for node in &self.chart.children {
            match node.record.kind {
                kind::DEFAULT_TEXT => is_usual = node.u16(0).is_some_and(|id| id >= 2),
                kind::TEXT if is_usual => {
                    is_usual = false;
                    font = node.child(kind::FONT).and_then(|f| f.u16(0)).or(font);
                }
                _ => {}
            }
        }
        font
    }

    fn write(&self) -> String {
        let groups = self.groups();
        let mut out = String::from(HEAD);
        let is_1904 = self.globals.properties.iter().any(|p| p.0 == "date1904");
        out.push_str(&flag("date1904", is_1904));
        out.push_str(&flag("roundedCorners", false));
        out.push_str("<c:chart>");
        let title = self.linked_text(&self.chart.children, 1);
        out.push_str(title.as_deref().unwrap_or_default());
        out.push_str(&flag("autoTitleDeleted", title.is_none()));
        if let Some(view) = groups.iter().find_map(|g| g.node.child(kind::VIEW_3D)) {
            out.push_str(&view_3d(view).unwrap_or_default());
            self.walls(&mut out);
        }
        out.push_str("<c:plotArea>");
        out.push_str(&self.plot_layout());
        self.write_groups(&groups, &mut out);
        if let Some(table) = self.chart.child(kind::TABLE) {
            let flags = table.u16(0).unwrap_or(0);
            out.push_str("<c:dTable>");
            for (bit, name) in [
                "showHorzBorder",
                "showVertBorder",
                "showOutline",
                "showKeys",
            ]
            .into_iter()
            .enumerate()
            {
                out.push_str(&flag(name, flags >> bit & 1 != 0));
            }
            out.push_str("</c:dTable>");
        }
        if let Some(frame) = self.plot_frame() {
            out.push_str(&self.frame_look(frame, looks::Usual::Plot));
        }
        out.push_str("</c:plotArea>");
        if let Some(legend) = groups.iter().find_map(|g| g.node.child(kind::LEGEND)) {
            self.legend(legend, &mut out);
        }
        let settings = self.chart.child(kind::SETTINGS);
        let flags = settings.and_then(|s| s.u16(0)).unwrap_or(2);
        let blanks = settings.and_then(|s| s.u16(2)).unwrap_or(0) & 0xFF;
        out.push_str(&flag("plotVisOnly", flags & 2 != 0));
        let blanks = ["gap", "zero", "span"]
            .get(usize::from(blanks))
            .unwrap_or(&"gap");
        out.push_str(&value("dispBlanksAs", blanks));
        out.push_str("</c:chart>");
        let frame = self.chart.child(kind::FRAME);
        match frame {
            Some(frame) => out.push_str(&self.frame_look(frame, looks::Usual::Chart)),
            None => out.push_str("<c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>"),
        }
        out.push_str(&self.text_look(self.font, None, None));
        out.push_str("</c:chartSpace>");
        out
    }

    /// The frame after the record that says it belongs to the plot area.
    fn plot_frame(&self) -> Option<&Node<'a>> {
        let axes = self.chart.child(kind::AXES)?;
        let at = axes
            .children
            .iter()
            .position(|n| n.record.kind == kind::PLOT_AREA)?;
        axes.children
            .get(at + 1)
            .filter(|n| n.record.kind == kind::FRAME)
    }

    fn plot_layout(&self) -> String {
        // The newer record has more exact numbers.
        if let Some(layout) = self.chart.child(kind::PLOT_LAYOUT)
            && let Some(xml) = read_plot_layout(layout)
        {
            return xml;
        }
        let flags = self
            .chart
            .child(kind::SETTINGS)
            .and_then(|s| s.u16(0))
            .unwrap_or(0);
        let place = self
            .chart
            .child(kind::AXES)
            .and_then(|a| a.child(kind::PLACE));
        // Both bits together mean that someone moved the plot area.
        let numbers = place.filter(|_| flags & 0x18 == 0x18).and_then(read_place);
        match numbers {
            Some([x, y, w, h]) if w > 0.0 && h > 0.0 => {
                layout(Some("inner"), [Some(x), Some(y), Some(w), Some(h)])
            }
            _ => "<c:layout/>".into(),
        }
    }

    fn legend(&self, legend: &Node<'a>, out: &mut String) {
        let kind = legend.bytes().0.get(16).copied().unwrap_or(3);
        let place = match kind {
            0 => "b",
            1 => "tr",
            2 => "t",
            4 => "l",
            _ => "r",
        };
        out.push_str("<c:legend>");
        out.push_str(&value("legendPos", place));
        for (series, node) in self.series().enumerate() {
            // An entry of the legend that someone removed.
            let is_gone = node
                .all(0x1043)
                .any(|e| e.u16(0) == Some(0xFFFF) && e.u16(2).is_some_and(|f| f & 1 != 0));
            if is_gone {
                let _ = write!(
                    out,
                    r#"<c:legendEntry><c:idx val="{series}"/><c:delete val="1"/></c:legendEntry>"#
                );
            }
        }
        if kind == 7 {
            let place = legend.child(kind::PLACE).and_then(read_place);
            if let Some([x, y, ..]) = place {
                out.push_str(&layout(None, [Some(x), Some(y), None, None]));
            }
        }
        out.push_str(&flag("overlay", false));
        if let Some(frame) = legend.child(kind::FRAME) {
            out.push_str(&self.frame_look(frame, looks::Usual::Chart));
        }
        if let Some(text) = legend.child(kind::TEXT) {
            let font = text.child(kind::FONT).and_then(|f| f.u16(0));
            let own = legend.child(kind::TEXT_XML);
            out.push_str(&self.text_look(font, None, own));
        }
        out.push_str("</c:legend>");
    }

    /// A formula of the chart, with the parentheses that several areas need.
    fn formula(&self, tokens: &[u8]) -> Option<String> {
        let formulas = Formulas {
            version: match self.globals.text.is_old() {
                true => Version::Old,
                false => Version::Xls,
            },
            names: &self.globals.links,
        };
        let tokens = Tokens { tokens, extra: &[] };
        let text = formulas.text(tokens, (0, 0), Offsets::Marked)?;
        let mut is_quoted = false;
        let has_parts = text.chars().any(|c| {
            is_quoted ^= c == '\'';
            c == ',' && !is_quoted
        });
        Some(if has_parts && !text.starts_with('(') {
            format!("({text})")
        } else {
            text
        })
    }
}

/// Where a part of the chart is, as shares of the whole.
fn read_place(node: &Node<'_>) -> Option<[f64; 4]> {
    let mut b = node.bytes();
    b.skip(4)?;
    let mut number = || {
        let n = f64::from(b.i16()?) / 4_000.0;
        b.skip(2);
        Some(n)
    };
    let place = [
        number()?,
        number()?,
        number().unwrap_or(0.0),
        number().unwrap_or(0.0),
    ];
    let is_fine = place[..2].iter().all(|n| (0.0..=1.0).contains(n));
    is_fine.then_some(place)
}

fn read_plot_layout(node: &Node<'_>) -> Option<String> {
    let mut b = node.record.newer();
    b.skip(4)?;
    let is_inner = b.u16()? & 1 != 0;
    b.skip(8)?;
    let modes = [b.u16()?, b.u16()?, b.u16()?, b.u16()?];
    let mut numbers = [None; 4];
    for (i, mode) in modes.into_iter().enumerate() {
        let number = b.f64()?;
        // A share of the chart, or for the size also one from the edge.
        let is_known = if i < 2 {
            mode == 2
        } else {
            mode == 1 || mode == 2
        };
        if is_known && (0.0..=1.0).contains(&number) {
            let start = if mode == 2 && i >= 2 {
                numbers[i - 2].unwrap_or(0.0)
            } else {
                0.0
            };
            numbers[i] = Some(number - start).filter(|n| *n >= 0.0);
        }
    }
    let is_whole = numbers.iter().all(Option::is_some);
    let target = if is_inner { "inner" } else { "outer" };
    is_whole.then(|| layout(Some(target), numbers))
}

fn layout(target: Option<&str>, numbers: [Option<f64>; 4]) -> String {
    let mut out = String::from("<c:layout><c:manualLayout>");
    if let Some(target) = target {
        out.push_str(&value("layoutTarget", target));
    }
    out.push_str(r#"<c:xMode val="edge"/><c:yMode val="edge"/>"#);
    for (name, number) in ["x", "y", "w", "h"].into_iter().zip(numbers) {
        if let Some(number) = number {
            out.push_str(&value(name, number));
        }
    }
    out.push_str("</c:manualLayout></c:layout>");
    out
}

fn view_3d(node: &Node<'_>) -> Option<String> {
    let mut b = node.bytes();
    let (rotation, elevation, distance) = (b.i16()?, b.i16()?, b.i16()?);
    let (height, depth) = (b.i16()?, b.i16()?);
    b.skip(2)?;
    let flags = b.u16()?;
    let is_auto = flags & 4 != 0;
    let mut out = String::from("<c:view3D>");
    out.push_str(&value("rotX", elevation.clamp(-90, 90)));
    if !is_auto {
        out.push_str(&value("hPercent", height.clamp(5, 500)));
    }
    out.push_str(&value("rotY", rotation.clamp(0, 360)));
    out.push_str(&value("depthPercent", depth.clamp(20, 2_000)));
    out.push_str(&flag("rAngAx", flags & 1 == 0));
    if flags & 1 != 0 {
        // The new files have twice the angle.
        out.push_str(&value("perspective", distance.clamp(0, 100) * 2));
    }
    out.push_str("</c:view3D>");
    Some(out)
}
