//! The series of a chart and the groups in which they are drawn.

use std::fmt::Write as _;

use super::looks::{Usual, text_cache};
use super::{Cache, Node, Value, Writer, flag, kind, value};
use crate::sheets::xml::escape;

/// Points that get a color of their own, as the slices of a pie do.
const MAX_COLORED: usize = 256;

/// Series that are drawn the same way on the same axes.
pub struct Group<'n, 'a> {
    pub node: &'n Node<'a>,
    /// The record that says how they are drawn.
    kind: &'n Node<'a>,
    /// Whether their values are on the second axes.
    pub axes: usize,
}

/// Where the values of a series are.
pub struct Source {
    id: u8,
    pub formula: Option<String>,
    number: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Bar,
    Line,
    Pie,
    Doughnut,
    Area,
    Scatter,
    Bubble,
    Radar,
    Surface,
}

/// Cells of the chart's own memory, by what they are for.
const VALUES: u16 = 1;
const CATEGORIES: u16 = 2;
const BUBBLES: u16 = 3;

impl<'a> Group<'_, 'a> {
    fn flags(&self, at: usize) -> u16 {
        self.kind.u16(at).unwrap_or(0)
    }

    fn family(&self) -> Family {
        match self.kind.record.kind {
            kind::BAR => Family::Bar,
            kind::LINES => Family::Line,
            kind::PIE if self.flags(2) > 0 => Family::Doughnut,
            kind::PIE | kind::PIE_OF_PIE => Family::Pie,
            kind::AREAS => Family::Area,
            kind::SCATTER if self.flags(4) & 1 != 0 => Family::Bubble,
            kind::SCATTER => Family::Scatter,
            kind::SURFACE => Family::Surface,
            _ => Family::Radar,
        }
    }

    pub fn has_axes(&self) -> bool {
        !matches!(self.family(), Family::Pie | Family::Doughnut)
    }

    /// Whether both axes have numbers.
    pub fn has_number_x(&self) -> bool {
        matches!(self.family(), Family::Scatter | Family::Bubble)
    }

    pub fn is_solid(&self) -> bool {
        self.node.child(kind::VIEW_3D).is_some()
    }

    /// Whether bars lie on their side.
    pub fn is_flat(&self) -> bool {
        self.family() == Family::Bar && self.flags(4) & 1 != 0
    }

    /// Whether the series stand one behind the other, on an axis of their own.
    pub fn has_depth(&self) -> bool {
        self.is_solid()
            && match self.family() {
                Family::Bar | Family::Area | Family::Line => self.grouping() == "standard",
                Family::Surface => true,
                _ => false,
            }
    }

    fn grouping(&self) -> &'static str {
        let flags = match self.family() {
            Family::Bar => self.flags(4) >> 1,
            _ => self.flags(0),
        };
        if flags & 2 != 0 {
            return "percentStacked";
        }
        if flags & 1 != 0 {
            return "stacked";
        }
        let is_clustered = self
            .node
            .child(kind::VIEW_3D)
            .is_none_or(|v| v.u16(12).unwrap_or(0) & 2 != 0);
        if self.family() == Family::Bar && is_clustered {
            "clustered"
        } else {
            "standard"
        }
    }

    /// The name of the place of a label, where charts of this kind have it.
    fn label_place(&self, code: u16) -> Option<&'static str> {
        let family = self.family();
        let is_bar = family == Family::Bar;
        let is_pie = family == Family::Pie;
        let is_spot = matches!(family, Family::Line | Family::Scatter | Family::Bubble);
        if self.is_solid() && !is_pie {
            return None;
        }
        match code {
            1 if is_pie || is_bar && self.grouping() == "clustered" => Some("outEnd"),
            2 if is_pie || is_bar => Some("inEnd"),
            3 if is_pie || is_bar || is_spot => Some("ctr"),
            4 if is_bar => Some("inBase"),
            5 if is_spot => Some("t"),
            6 if is_spot => Some("b"),
            7 if is_spot => Some("l"),
            8 if is_spot => Some("r"),
            0 | 9 if is_pie => Some("bestFit"),
            _ => None,
        }
    }
}

/// What a label shows.
struct Shown {
    key: bool,
    value: bool,
    category: bool,
    series: bool,
    percent: bool,
    bubble: bool,
    separator: Option<String>,
}

impl Shown {
    fn to_xml(&self) -> String {
        let mut out = String::new();
        for (name, on) in [
            ("showLegendKey", self.key),
            ("showVal", self.value),
            ("showCatName", self.category),
            ("showSerName", self.series),
            ("showPercent", self.percent),
            ("showBubbleSize", self.bubble),
        ] {
            out.push_str(&flag(name, on));
        }
        if let Some(text) = &self.separator {
            let _ = write!(out, "<c:separator>{}</c:separator>", escape(text));
        }
        out
    }
}

/// The format of a whole series is stored under this number of a point.
const WHOLE: u16 = 0xFFFF;

impl<'a> Writer<'_, 'a> {
    pub fn series(&self) -> impl Iterator<Item = &Node<'a>> {
        self.chart.all(kind::SERIES)
    }

    pub fn groups(&self) -> Vec<Group<'_, 'a>> {
        let mut out = Vec::new();
        for (axes, node) in self.chart.all(kind::AXES).take(2).enumerate() {
            for node in node.all(kind::GROUP) {
                let kind = node.children.iter().find(|n| {
                    matches!(
                        n.record.kind,
                        kind::BAR
                            | kind::LINES
                            | kind::PIE
                            | kind::AREAS
                            | kind::SCATTER
                            | kind::RADAR
                            | kind::RADAR_AREA
                            | kind::SURFACE
                            | kind::PIE_OF_PIE
                    )
                });
                if let Some(kind) = kind {
                    out.push(Group { node, kind, axes });
                }
            }
        }
        out
    }

    pub fn source(&self, node: &Node<'a>) -> Option<Source> {
        let mut b = node.bytes();
        let (id, kind) = (b.u8()?, b.u8()?);
        let flags = b.u16()?;
        let number = b.u16()?;
        let count = b.len16()?;
        let tokens = b.take(count)?;
        let formula = if kind == 2 {
            self.formula(tokens)
        } else {
            None
        };
        Some(Source {
            id,
            formula,
            number: (flags & 1 != 0).then_some(number),
        })
    }

    /// Everything between the layout and the frame of the plot area.
    pub fn write_groups(&self, groups: &[Group<'_, 'a>], out: &mut String) {
        for (index, group) in groups.iter().enumerate() {
            let own: Vec<(usize, &Node<'a>)> = self
                .series()
                .enumerate()
                .filter(|(_, s)| {
                    let place = s.child(kind::SERIES_GROUP).and_then(|g| g.u16(0));
                    s.child(kind::PARENT).is_none() && usize::from(place.unwrap_or(0)) == index
                })
                .collect();
            self.write_group(group, &own, out);
        }
        self.axes(groups, out);
    }

    fn write_group(&self, group: &Group<'_, 'a>, series: &[(usize, &Node<'a>)], out: &mut String) {
        let family = group.family();
        let is_solid = group.is_solid();
        let is_split = group.kind.record.kind == kind::PIE_OF_PIE;
        let name = match (family, is_solid) {
            (Family::Bar, false) => "barChart",
            (Family::Bar, true) => "bar3DChart",
            (Family::Line, false) => "lineChart",
            (Family::Line, true) => "line3DChart",
            (Family::Pie, _) if is_split => "ofPieChart",
            (Family::Pie, false) => "pieChart",
            (Family::Pie, true) => "pie3DChart",
            (Family::Doughnut, _) => "doughnutChart",
            (Family::Area, false) => "areaChart",
            (Family::Area, true) => "area3DChart",
            (Family::Scatter, _) => "scatterChart",
            (Family::Bubble, _) => "bubbleChart",
            (Family::Radar, _) => "radarChart",
            (Family::Surface, false) => "surfaceChart",
            (Family::Surface, true) => "surface3DChart",
        };
        let _ = write!(out, "<c:{name}>");
        match family {
            Family::Bar => {
                out.push_str(&value(
                    "barDir",
                    if group.is_flat() { "bar" } else { "col" },
                ));
                out.push_str(&value("grouping", group.grouping()));
            }
            Family::Line | Family::Area => out.push_str(&value("grouping", group.grouping())),
            Family::Scatter => out.push_str(&value("scatterStyle", "lineMarker")),
            Family::Radar => {
                let is_filled = group.kind.record.kind == kind::RADAR_AREA;
                out.push_str(&value(
                    "radarStyle",
                    if is_filled { "filled" } else { "marker" },
                ));
            }
            Family::Surface => out.push_str(&flag("wireframe", group.flags(0) & 1 == 0)),
            Family::Pie if is_split => {
                let is_bar = group.kind.bytes().u8() == Some(2);
                out.push_str(&value("ofPieType", if is_bar { "bar" } else { "pie" }));
            }
            Family::Pie | Family::Doughnut | Family::Bubble => {}
        }
        let is_varied = group.node.u16(16).unwrap_or(0) & 1 != 0;
        if family != Family::Surface {
            out.push_str(&flag("varyColors", is_varied));
        }
        let is_varied = is_varied && (series.len() == 1 || !group.has_axes());
        for (index, node) in series {
            self.write_series(group, *index, node, is_varied, out);
        }
        let lines: Vec<(u16, Option<&Node<'a>>)> = group
            .node
            .children
            .windows(2)
            .filter(|w| w[0].record.kind == kind::GROUP_LINE)
            .filter_map(|w| {
                let line = (w[1].record.kind == kind::LINE).then_some(&w[1]);
                Some((w[0].u16(0)?, line))
            })
            .collect();
        let line = |id: u16, name: &str, out: &mut String| {
            if let Some((_, own)) = lines.iter().find(|l| l.0 == id) {
                let look = self.line(*own, Usual::Chart).unwrap_or_default();
                let _ = write!(out, "<c:{name}><c:spPr>{look}</c:spPr></c:{name}>");
            }
        };
        match family {
            Family::Bar => {
                let gap = group.flags(2).min(500);
                out.push_str(&value("gapWidth", gap));
                if is_solid {
                    let view = group.node.child(kind::VIEW_3D);
                    let depth = view.and_then(|v| v.u16(10)).unwrap_or(150);
                    out.push_str(&value("gapDepth", depth.min(500)));
                } else {
                    // The old files count the overlap the other way around.
                    let overlap = -group.flags(0).cast_signed().clamp(-100, 100);
                    if overlap != 0 {
                        out.push_str(&value("overlap", overlap));
                    }
                    line(2, "serLines", out);
                }
            }
            Family::Line => {
                line(0, "dropLines", out);
                if !is_solid {
                    line(1, "hiLowLines", out);
                    self.drop_bars(group, out);
                    out.push_str(&flag("marker", true));
                }
            }
            Family::Area => line(0, "dropLines", out),
            Family::Pie if is_split => pie_of_pie(group.kind, out),
            Family::Pie if is_solid => {}
            Family::Pie | Family::Doughnut => {
                out.push_str(&value("firstSliceAng", group.flags(0).min(360)));
                if family == Family::Doughnut {
                    out.push_str(&value("holeSize", group.flags(2).clamp(10, 90)));
                }
            }
            Family::Bubble => {
                out.push_str(&value("bubbleScale", group.flags(0).min(300)));
                out.push_str(&flag("showNegBubbles", group.flags(4) & 2 != 0));
                let is_width = group.flags(2) == 2;
                out.push_str(&value(
                    "sizeRepresents",
                    if is_width { "w" } else { "area" },
                ));
            }
            Family::Scatter | Family::Radar | Family::Surface => {}
        }
        if group.has_axes() {
            out.push_str(&super::axes::numbers(group));
        }
        let _ = write!(out, "</c:{name}>");
    }

    /// The bars between the first and the last line of a stock chart.
    fn drop_bars(&self, group: &Group<'_, 'a>, out: &mut String) {
        let bars: Vec<&Node<'a>> = group.node.all(kind::DROP_BAR).collect();
        let [up, down, ..] = bars[..] else {
            return;
        };
        let _ = write!(
            out,
            r#"<c:upDownBars><c:gapWidth val="{}"/><c:upBars>{}</c:upBars><c:downBars>{}</c:downBars></c:upDownBars>"#,
            up.u16(0).unwrap_or(150).min(500),
            self.frame_look(up, Usual::Chart),
            self.frame_look(down, Usual::Chart)
        );
    }

    fn write_series(
        &self,
        group: &Group<'_, 'a>,
        index: usize,
        node: &Node<'a>,
        is_varied: bool,
        out: &mut String,
    ) {
        let family = group.family();
        let base = group.node.child(kind::DATA_FORMAT);
        let own = node
            .all(kind::DATA_FORMAT)
            .find(|f| f.u16(0) == Some(WHOLE));
        let order = own.and_then(|f| f.u16(4)).map_or(index, usize::from);
        let is_line = matches!(family, Family::Line | Family::Scatter)
            || family == Family::Radar && group.kind.record.kind == kind::RADAR;
        let usual = |i: usize| {
            if is_line && !group.is_solid() {
                Usual::Line(i)
            } else {
                Usual::Filled(i)
            }
        };
        let find = |kind: u16| {
            own.and_then(|n| n.child(kind))
                .or_else(|| base.and_then(|n| n.child(kind)))
        };
        let _ = write!(
            out,
            r#"<c:ser><c:idx val="{index}"/><c:order val="{order}"/>"#
        );
        let sources: Vec<Source> = node
            .all(kind::SOURCE)
            .filter_map(|s| self.source(s))
            .collect();
        let source = |id: u8| sources.iter().find(|s| s.id == id);
        if let Some(name) = self.own_text(node) {
            let formula = source(0).and_then(|s| s.formula.as_deref());
            let _ = match formula {
                Some(f) => write!(
                    out,
                    "<c:tx><c:strRef>{}</c:strRef></c:tx>",
                    text_cache(f, &name)
                ),
                None => write!(out, "<c:tx><c:v>{}</c:v></c:tx>", escape(&name)),
            };
        }
        out.push_str(&self.series_look(own, base, usual(order)));
        let has_marker = is_line && !group.is_solid();
        let inverts = find(kind::AREA).and_then(|a| a.u16(10)).unwrap_or(0) & 2 != 0;
        match family {
            Family::Bar | Family::Bubble => out.push_str(&flag("invertIfNegative", inverts)),
            Family::Pie | Family::Doughnut => {
                let explosion = find(kind::PIE_FORMAT).and_then(|p| p.u16(0)).unwrap_or(0);
                if explosion > 0 {
                    out.push_str(&value("explosion", explosion.min(400)));
                }
            }
            _ if has_marker => out.push_str(&self.marker(own, base, order)),
            _ => {}
        }
        let count = usize::from(node.u16(6).unwrap_or(0));
        if family != Family::Surface {
            self.write_points(
                group,
                node,
                own.or(base),
                is_varied.then_some(count),
                &usual,
                out,
            );
            self.write_labels(group, index, node, own, out);
        }
        let can_trend = !group.is_solid()
            && !matches!(
                family,
                Family::Pie | Family::Doughnut | Family::Radar | Family::Surface
            );
        if can_trend {
            self.write_additions(index, family, out);
        }
        let labels = self.values(index, source(2), CATEGORIES, node.u16(4));
        let numbers = self.values(index, source(1), VALUES, node.u16(6));
        let (x, y) = if group.has_number_x() {
            ("xVal", "yVal")
        } else {
            ("cat", "val")
        };
        for (name, data) in [(x, labels), (y, numbers)] {
            if let Some(data) = data {
                let _ = write!(out, "<c:{name}>{data}</c:{name}>");
            }
        }
        let shape = find(kind::SERIES_FORMAT)
            .and_then(|f| f.u16(0))
            .unwrap_or(0);
        match family {
            Family::Bar if group.is_solid() => {
                if let Some(shape) = find(kind::BAR_SHAPE).and_then(|s| s.u16(0)) {
                    out.push_str(&value("shape", bar_shape(shape)));
                }
            }
            Family::Line if !group.is_solid() => out.push_str(&flag("smooth", shape & 1 != 0)),
            Family::Scatter => out.push_str(&flag("smooth", shape & 1 != 0)),
            Family::Bubble => {
                if let Some(data) = self.values(index, source(3), BUBBLES, node.u16(10)) {
                    let _ = write!(out, "<c:bubbleSize>{data}</c:bubbleSize>");
                }
                out.push_str(&flag("bubble3D", shape & 2 != 0));
            }
            _ => {}
        }
        out.push_str("</c:ser>");
    }

    /// Points that look different from their series. `colored` is how many there are when each has
    /// a color of its own.
    fn write_points(
        &self,
        group: &Group<'_, 'a>,
        node: &Node<'a>,
        base: Option<&Node<'a>>,
        colored: Option<usize>,
        usual: &dyn Fn(usize) -> Usual,
        out: &mut String,
    ) {
        let mut own: Vec<(usize, Option<&Node<'a>>)> = node
            .all(kind::DATA_FORMAT)
            .filter_map(|f| Some((f.u16(0).filter(|p| *p != WHOLE)?.into(), Some(f))))
            .collect();
        own.extend((0..colored.unwrap_or(0).min(MAX_COLORED)).map(|p| (p, None)));
        own.sort_by_key(|(point, format)| (*point, format.is_none()));
        own.dedup_by_key(|(point, _)| *point);
        let series = node
            .all(kind::DATA_FORMAT)
            .find(|f| f.u16(0) == Some(WHOLE))
            .and_then(|f| f.u16(4))
            .unwrap_or(0);
        let family = group.family();
        for (point, format) in own {
            let color = if colored.is_some() {
                point
            } else {
                series.into()
            };
            let usual = usual(color);
            let _ = write!(out, r#"<c:dPt><c:idx val="{point}"/>"#);
            match family {
                Family::Bar | Family::Bubble => out.push_str(&flag("invertIfNegative", false)),
                Family::Line | Family::Scatter | Family::Radar => {
                    if matches!(usual, Usual::Line(_)) {
                        out.push_str(&self.marker(format, base, color));
                    }
                }
                _ => {}
            }
            out.push_str(&flag("bubble3D", false));
            let explosion = format
                .and_then(|f| f.child(kind::PIE_FORMAT))
                .and_then(|p| p.u16(0))
                .filter(|_| matches!(family, Family::Pie | Family::Doughnut));
            if let Some(share) = explosion.filter(|e| *e > 0) {
                out.push_str(&value("explosion", share.min(400)));
            }
            out.push_str(&self.series_look(format, base, usual));
            out.push_str("</c:dPt>");
        }
    }

    fn write_labels(
        &self,
        group: &Group<'_, 'a>,
        index: usize,
        node: &Node<'a>,
        own: Option<&Node<'a>>,
        out: &mut String,
    ) {
        let mut texts: Vec<(u16, &Node<'a>)> = self
            .chart
            .all(kind::TEXT)
            .filter_map(|text| {
                let link = text.child(kind::LINK)?;
                let is_own = link.u16(0)? == 4 && usize::from(link.u16(2)?) == index;
                is_own.then_some((link.u16(4)?, text))
            })
            .collect();
        texts.sort_by_key(|t| t.0);
        texts.dedup_by_key(|t| t.0);
        let simple = own
            .or(group.node.child(kind::DATA_FORMAT))
            .and_then(|f| f.child(kind::ATTACHED_LABEL))
            .and_then(|l| l.u16(0))
            .unwrap_or(0);
        let whole = texts.iter().find(|t| t.0 == WHOLE).map(|t| t.1);
        let points: Vec<_> = texts.iter().filter(|t| t.0 != WHOLE).collect();
        // Points can also have simple labels without any text.
        let marked: Vec<(u16, u16)> = node
            .all(kind::DATA_FORMAT)
            .filter_map(|f| {
                let point = f.u16(0).filter(|p| *p != WHOLE)?;
                let flags = f.child(kind::ATTACHED_LABEL)?.u16(0)?;
                let is_new = points.iter().all(|t| t.0 != point) && flags != simple;
                is_new.then_some((point, flags))
            })
            .collect();
        if whole.is_none() && points.is_empty() && marked.is_empty() && simple == 0 {
            return;
        }
        out.push_str("<c:dLbls>");
        let mut all: Vec<(u16, Option<&Node<'a>>, u16)> = points
            .iter()
            .map(|t| (t.0, Some(t.1), 0))
            .chain(marked.iter().map(|m| (m.0, None, m.1)))
            .collect();
        all.sort_by_key(|p| p.0);
        for (point, text, flags) in all {
            let _ = write!(out, r#"<c:dLbl><c:idx val="{point}"/>"#);
            match text {
                Some(text) if text.u16(24).unwrap_or(0) & 0x40 != 0 => {
                    out.push_str(&flag("delete", true));
                }
                Some(text) => {
                    let is_auto = text.u16(24).unwrap_or(0) & 0x10 != 0;
                    if let Some(own) = self.own_text(text).filter(|_| !is_auto) {
                        let rich = self.rich_text(text, &own);
                        let _ = write!(out, "<c:tx><c:rich>{rich}</c:rich></c:tx>");
                    }
                    self.label(group, text, out);
                }
                None if flags == 0 => out.push_str(&flag("delete", true)),
                None => out.push_str(&simple_label(flags).to_xml()),
            }
            out.push_str("</c:dLbl>");
        }
        match whole {
            Some(text) if text.u16(24).unwrap_or(0) & 0x40 == 0 => self.label(group, text, out),
            _ => out.push_str(&simple_label(simple).to_xml()),
        }
        if !group.has_axes() {
            let has_lines = group.kind.record.kind == kind::PIE && group.flags(4) & 2 != 0;
            out.push_str(&flag("showLeaderLines", has_lines));
        }
        out.push_str("</c:dLbls>");
    }

    /// The look of a label, its place, and what it shows.
    fn label(&self, group: &Group<'_, 'a>, text: &Node<'a>, out: &mut String) {
        let source = text.all(kind::SOURCE).find_map(|s| self.source(s));
        if let Some(code) = source
            .and_then(|s| s.number)
            .and_then(|n| self.globals.looks.number_code(n))
        {
            let _ = write!(
                out,
                r#"<c:numFmt formatCode="{}" sourceLinked="0"/>"#,
                escape(&code)
            );
        }
        if let Some(frame) = text.child(kind::FRAME) {
            out.push_str(&self.frame_look(frame, Usual::Text));
        }
        let font = text.child(kind::FONT).and_then(|f| f.u16(0));
        if font.is_some() {
            out.push_str(&self.text_look(font, text.u16(30), text.child(kind::TEXT_XML)));
        }
        let place = text.u16(28).unwrap_or(0) & 0xF;
        if let Some(place) = group.label_place(place) {
            out.push_str(&value("dLblPos", place));
        }
        let flags = text.u16(24).unwrap_or(0);
        let on = |bit: u16| flags >> bit & 1 != 0;
        let mut shown = Shown {
            key: on(1),
            value: on(2),
            category: on(14) || on(11),
            series: false,
            percent: on(12) || on(11),
            bubble: on(13),
            separator: None,
        };
        if let Some(parts) = text.child(kind::LABEL_PARTS) {
            let mut b = parts.record.newer();
            if let Some(flags) = b.u16() {
                shown.series = flags & 1 != 0;
                shown.category = flags & 2 != 0;
                shown.value = flags & 4 != 0;
                shown.percent = flags & 8 != 0;
                shown.bubble = flags & 16 != 0;
                shown.separator = b.long_text().filter(|t| !t.is_empty());
            }
        }
        out.push_str(&shown.to_xml());
    }

    /// Trendlines and error bars, which are series of their own in the old files.
    fn write_additions(&self, index: usize, family: Family, out: &mut String) {
        let own = || {
            self.series().enumerate().filter(move |(_, s)| {
                let parent = s.child(kind::PARENT).and_then(|p| p.u16(0));
                parent.is_some_and(|p| usize::from(p) == index + 1)
            })
        };
        for (_, node) in own() {
            if let Some(trend) = node.child(kind::TREND) {
                let look = self.series_look(node.child(kind::DATA_FORMAT), None, Usual::Chart);
                let name = self.own_text(node);
                out.push_str(&trend_line(trend, &look, name).unwrap_or_default());
            }
        }
        let bars: Vec<ErrorBar> = own()
            .filter_map(|(at, node)| {
                let bar = node.child(kind::ERROR_BAR)?;
                let mut b = bar.bytes();
                let (side, amount) = (b.u8()?, b.u8()?);
                let has_ends = b.u8()? != 0;
                b.skip(1)?;
                let number = b.f64()?;
                let source = node
                    .all(kind::SOURCE)
                    .filter_map(|s| self.source(s))
                    .find(|s| s.id == 1);
                Some(ErrorBar {
                    side,
                    amount,
                    has_ends,
                    number,
                    values: self.values(at, source.as_ref(), VALUES, node.u16(6)),
                    look: self.series_look(node.child(kind::DATA_FORMAT), None, Usual::Chart),
                })
            })
            .collect();
        for (direction, plus, minus) in [("x", 1, 2), ("y", 3, 4)] {
            let find = |side: u8| bars.iter().find(|b| b.side == side);
            let can_be = direction == "y" || matches!(family, Family::Scatter | Family::Bubble);
            if can_be && let Some(xml) = error_bars(direction, find(plus), find(minus)) {
                out.push_str(&xml);
            }
        }
    }

    /// The cells with some values of a series, and what was in them.
    fn values(
        &self,
        series: usize,
        source: Option<&Source>,
        what: u16,
        count: Option<u16>,
    ) -> Option<String> {
        let source = source?;
        let index = u16::try_from(series).ok()?;
        let known = self.cache.values.get(&(what, index)).map(Vec::as_slice);
        let known = known.unwrap_or_default();
        if source.formula.is_none() && known.is_empty() {
            return None;
        }
        let is_text = what == CATEGORIES && known.iter().any(|v| matches!(v.1, Value::Text(_)));
        let code = source
            .number
            .and_then(|n| self.globals.looks.number_code(n));
        let points = Cache::to_xml(known, is_text, count.unwrap_or(0), code.as_deref());
        let kind = if is_text { "str" } else { "num" };
        Some(match &source.formula {
            Some(formula) => format!(
                "<c:{kind}Ref><c:f>{}</c:f><c:{kind}Cache>{points}</c:{kind}Cache></c:{kind}Ref>",
                escape(formula)
            ),
            None => format!("<c:{kind}Lit>{points}</c:{kind}Lit>"),
        })
    }
}

impl Cache {
    fn to_xml(points: &[(u16, Value)], is_text: bool, count: u16, code: Option<&str>) -> String {
        let mut out = String::new();
        if !is_text {
            let code = escape(code.unwrap_or("General"));
            let _ = write!(out, "<c:formatCode>{code}</c:formatCode>");
        }
        let most = points.iter().map(|p| usize::from(p.0) + 1).max();
        let count = most.unwrap_or(0).max(count.into());
        out.push_str(&value("ptCount", count));
        for (at, point) in points {
            let text = match point {
                Value::Number(n) => n.to_string(),
                Value::Text(text) if is_text => escape(text),
                Value::Text(_) => continue,
            };
            let _ = write!(out, r#"<c:pt idx="{at}"><c:v>{text}</c:v></c:pt>"#);
        }
        out
    }
}

struct ErrorBar {
    side: u8,
    amount: u8,
    has_ends: bool,
    number: f64,
    values: Option<String>,
    look: String,
}

fn error_bars(
    direction: &str,
    plus: Option<&ErrorBar>,
    minus: Option<&ErrorBar>,
) -> Option<String> {
    let first = plus.or(minus)?;
    let side = match (plus, minus) {
        (Some(_), Some(_)) => "both",
        (Some(_), None) => "plus",
        _ => "minus",
    };
    let amount = match first.amount {
        1 => "percentage",
        3 => "stdDev",
        4 => "cust",
        5 => "stdErr",
        _ => "fixedVal",
    };
    let mut out = format!(
        r#"<c:errBars><c:errDir val="{direction}"/><c:errBarType val="{side}"/><c:errValType val="{amount}"/>"#
    );
    out.push_str(&flag("noEndCap", !first.has_ends));
    if first.amount == 4 {
        for (name, bar) in [("plus", plus), ("minus", minus)] {
            if let Some(values) = bar.and_then(|b| b.values.as_deref()) {
                let _ = write!(out, "<c:{name}>{values}</c:{name}>");
            }
        }
    } else if first.number.is_finite() {
        out.push_str(&value("val", first.number));
    }
    out.push_str(&first.look);
    out.push_str("</c:errBars>");
    Some(out)
}

fn trend_line(node: &Node<'_>, look: &str, name: Option<String>) -> Option<String> {
    let mut b = node.bytes();
    let (kind, order) = (b.u8()?, b.u8()?);
    let crossing = b.f64()?;
    let (has_equation, has_fit) = (b.u8()? != 0, b.u8()? != 0);
    let (forward, backward) = (b.f64()?, b.f64()?);
    let name = name
        .map(|n| format!("<c:name>{}</c:name>", escape(&n)))
        .unwrap_or_default();
    let mut out = format!("<c:trendline>{name}{look}");
    let kind = match kind {
        0 if order < 2 => "linear",
        0 => "poly",
        1 => "exp",
        2 => "log",
        3 => "power",
        _ => "movingAvg",
    };
    out.push_str(&value("trendlineType", kind));
    match kind {
        "poly" => out.push_str(&value("order", order.clamp(2, 6))),
        "movingAvg" => out.push_str(&value("period", order.max(2))),
        _ => {}
    }
    for (name, number) in [("forward", forward), ("backward", backward)] {
        if number.is_finite() && number > 0.0 {
            out.push_str(&value(name, number));
        }
    }
    if crossing.is_finite() && matches!(kind, "linear" | "poly" | "exp") {
        out.push_str(&value("intercept", crossing));
    }
    out.push_str(&flag("dispRSqr", has_fit));
    out.push_str(&flag("dispEq", has_equation));
    out.push_str("</c:trendline>");
    Some(out)
}

fn pie_of_pie(node: &Node<'_>, out: &mut String) {
    let mut read = || {
        let mut b = node.bytes();
        b.skip(1)?;
        let is_auto = b.u8()? != 0;
        let split = b.u16()?;
        let numbers = (b.i16()?, b.i16()?);
        let (size, gap) = (b.i16()?, b.i16()?);
        let limit = b.f64()?;
        out.push_str(&value("gapWidth", gap.clamp(0, 500)));
        if !is_auto {
            let (name, position) = match split {
                0 => ("pos", f64::from(numbers.0)),
                1 => ("val", limit),
                2 => ("percent", f64::from(numbers.1)),
                _ => ("auto", 0.0),
            };
            out.push_str(&value("splitType", name));
            if name != "auto" && position.is_finite() {
                out.push_str(&value("splitPos", position));
            }
        }
        out.push_str(&value("secondPieSize", size.clamp(5, 200)));
        Some(())
    };
    read();
}

fn bar_shape(shape: u16) -> &'static str {
    match shape.to_le_bytes() {
        [1, 0] => "cylinder",
        [0, 1] => "pyramid",
        [1, 1] => "cone",
        [0, 2] => "pyramidToMax",
        [1, 2] => "coneToMax",
        _ => "box",
    }
}

fn simple_label(flags: u16) -> Shown {
    let on = |bit: u16| flags >> bit & 1 != 0;
    Shown {
        key: false,
        value: on(0),
        category: on(4) || on(2),
        series: on(6),
        percent: on(1) || on(2),
        bubble: on(5),
        separator: None,
    }
}
