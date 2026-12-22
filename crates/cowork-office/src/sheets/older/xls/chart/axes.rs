//! The axes of a chart.

use std::fmt::Write as _;

use super::looks::Usual;
use super::series::Group;
use super::{Node, Writer, flag, kind, value};
use crate::sheets::xml::escape;

/// The numbers by which charts know their axes.
const FIRST: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Category,
    Value,
    Series,
}

fn number(axes: usize, role: Role) -> usize {
    FIRST + axes * 10 + role as usize
}

/// The numbers of the axes that a group uses.
pub fn numbers(group: &Group<'_, '_>) -> String {
    let mut out = String::new();
    for role in [Role::Category, Role::Value] {
        out.push_str(&value("axId", number(group.axes, role)));
    }
    if group.has_depth() {
        out.push_str(&value("axId", number(group.axes, Role::Series)));
    }
    out
}

/// Where one axis meets another.
enum Crossing {
    Usual,
    End,
    At(f64),
}

impl Crossing {
    fn to_xml(&self) -> String {
        match self {
            Self::Usual => value("crosses", "autoZero"),
            Self::End => value("crosses", "max"),
            Self::At(place) => value("crossesAt", place),
        }
    }
}

fn number_at(node: &Node<'_>, at: usize) -> Option<f64> {
    let mut b = node.bytes();
    b.skip(at)?;
    b.f64().filter(|n| n.is_finite())
}

/// Where the axis of the values meets the categories.
fn value_crossing(axis: Option<&Node<'_>>, is_second: bool) -> Crossing {
    let usual = if is_second {
        Crossing::End
    } else {
        Crossing::Usual
    };
    let Some(axis) = axis else {
        return usual;
    };
    if let Some(range) = axis.child(kind::VALUE_RANGE) {
        return crossing_at_value(range);
    }
    let Some(range) = axis.child(kind::CATEGORY_RANGE) else {
        return usual;
    };
    let flags = range.u16(6).unwrap_or(0);
    match range.u16(0) {
        _ if flags & 2 != 0 => Crossing::End,
        Some(place) if place > 1 => Crossing::At(place.into()),
        _ => Crossing::Usual,
    }
}

fn crossing_at_value(range: &Node<'_>) -> Crossing {
    let flags = range.u16(40).unwrap_or(0);
    if flags & 0x80 != 0 {
        return Crossing::End;
    }
    let place = number_at(range, 32).filter(|_| flags & 0x10 == 0);
    place.map_or(Crossing::Usual, Crossing::At)
}

impl<'a> Writer<'_, 'a> {
    pub fn axes(&self, groups: &[Group<'_, 'a>], out: &mut String) {
        for (index, node) in self.chart.all(kind::AXES).take(2).enumerate() {
            let Some(group) = groups.iter().find(|g| g.axes == index && g.has_axes()) else {
                continue;
            };
            let find = |role: u16| node.all(kind::AXIS).find(|a| a.u16(0) == Some(role));
            let (category, values, depth) = (find(0), find(1), find(2));
            let titles = |link: u16| self.linked_text(&node.children, link);
            let is_second = index == 1;
            let is_flat = group.is_flat();
            let is_far = is_second;
            let places = match (is_flat, is_far) {
                (false, false) => ("b", "l"),
                (false, true) => ("b", "r"),
                (true, false) => ("l", "b"),
                (true, true) => ("l", "t"),
            };
            let own_crossing = values
                .and_then(|v| v.child(kind::VALUE_RANGE))
                .map_or(Crossing::Usual, crossing_at_value);
            let mut axis = Axis {
                node: category,
                role: Role::Category,
                axes: index,
                place: places.0,
                title: titles(3),
                crossing: own_crossing,
                crosses: Role::Value,
                is_between: false,
            };
            if group.has_number_x() {
                axis.role = Role::Category;
                self.number_axis(&axis, out);
            } else {
                self.category_axis(&axis, out);
            }
            let is_between = category
                .and_then(|c| c.child(kind::CATEGORY_RANGE))
                .and_then(|r| r.u16(6))
                .map_or(!group.has_number_x(), |flags| flags & 1 != 0);
            let axis = Axis {
                node: values,
                role: Role::Value,
                axes: index,
                place: places.1,
                title: titles(2),
                crossing: value_crossing(category, is_second),
                crosses: Role::Category,
                is_between,
            };
            self.number_axis(&axis, out);
            if group.has_depth() {
                let axis = Axis {
                    node: depth,
                    role: Role::Series,
                    axes: index,
                    place: "b",
                    title: titles(7),
                    crossing: Crossing::Usual,
                    crosses: Role::Category,
                    is_between: false,
                };
                out.push_str("<c:serAx>");
                self.common(&axis, "", "", out);
                out.push_str("</c:serAx>");
            }
        }
    }

    fn number_axis(&self, axis: &Axis<'_, 'a>, out: &mut String) {
        let range = axis.node.and_then(|n| n.child(kind::VALUE_RANGE));
        let flags = range.and_then(|r| r.u16(40)).unwrap_or(0x1F);
        let is_log = flags & 0x20 != 0;
        // A logarithmic axis stores the powers of ten.
        let read = |bit: u16, at: usize| {
            let number = number_at(range?, at).filter(|_| flags >> bit & 1 == 0)?;
            Some(if is_log && at < 16 {
                10f64.powf(number)
            } else {
                number
            })
        };
        let start = if is_log {
            value("logBase", 10)
        } else {
            String::new()
        };
        let mut limits = String::new();
        for (name, number) in [("max", read(1, 8)), ("min", read(0, 0))] {
            if let Some(number) = number.filter(|n| n.is_finite()) {
                limits.push_str(&value(name, number));
            }
        }
        out.push_str("<c:valAx>");
        self.common(axis, &start, &limits, out);
        let between = if axis.is_between { "between" } else { "midCat" };
        out.push_str(&value("crossBetween", between));
        for (name, number) in [("majorUnit", read(2, 16)), ("minorUnit", read(3, 24))] {
            if let Some(number) = number.filter(|n| *n > 0.0) {
                out.push_str(&value(name, number));
            }
        }
        if let Some(units) = axis.node.and_then(|n| n.child(kind::UNITS)) {
            out.push_str(&display_units(units).unwrap_or_default());
        }
        out.push_str("</c:valAx>");
    }

    fn category_axis(&self, axis: &Axis<'_, 'a>, out: &mut String) {
        let dates = axis.node.and_then(|n| n.child(kind::DATE_AXIS));
        let date_flags = dates.and_then(|d| d.u16(16)).unwrap_or(0x80);
        let is_dates = date_flags & 0x10 != 0;
        let is_auto = date_flags & 0x80 != 0;
        let name = if is_dates { "dateAx" } else { "catAx" };
        let read = |bit: u16, at: usize| dates?.u16(at).filter(|_| date_flags >> bit & 1 == 0);
        let mut limits = String::new();
        if is_dates {
            for (name, number) in [("max", read(1, 2)), ("min", read(0, 0))] {
                if let Some(number) = number {
                    limits.push_str(&value(name, number));
                }
            }
        }
        let _ = write!(out, "<c:{name}>");
        self.common(axis, "", &limits, out);
        out.push_str(&flag("auto", is_auto));
        let labels = axis.node.and_then(|n| n.child(kind::CATEGORY_LABELS));
        let offset = labels.and_then(|l| l.u16(4)).unwrap_or(100).min(1_000);
        if is_dates {
            out.push_str(&value("lblOffset", offset));
            let unit = |at: usize| match dates.and_then(|d| d.u16(at)) {
                Some(1) => "months",
                Some(2) => "years",
                _ => "days",
            };
            if date_flags & 0x20 == 0 {
                out.push_str(&value("baseTimeUnit", unit(12)));
            }
            for (bit, at, name, unit_name) in [
                (2, 4, "majorUnit", "majorTimeUnit"),
                (3, 8, "minorUnit", "minorTimeUnit"),
            ] {
                if let Some(number) = read(bit, at).filter(|n| *n > 0) {
                    out.push_str(&value(name, number));
                    out.push_str(&value(unit_name, unit(at + 2)));
                }
            }
        } else {
            let align = match labels.and_then(|l| l.u16(6)) {
                Some(1) => "l",
                Some(3) => "r",
                _ => "ctr",
            };
            out.push_str(&value("lblAlgn", align));
            out.push_str(&value("lblOffset", offset));
            let range = axis.node.and_then(|n| n.child(kind::CATEGORY_RANGE));
            for (at, name) in [(2, "tickLblSkip"), (4, "tickMarkSkip")] {
                let step = range.and_then(|r| r.u16(at)).unwrap_or(1);
                if step > 1 {
                    out.push_str(&value(name, step));
                }
            }
            out.push_str(&flag("noMultiLvlLbl", false));
        }
        let _ = write!(out, "</c:{name}>");
    }

    /// What all kinds of axes have in common. `before` and `after` are the parts of the scale
    /// around its direction.
    fn common(&self, axis: &Axis<'_, 'a>, before: &str, after: &str, out: &mut String) {
        let node = axis.node;
        let own = |kind: u16| node.and_then(|n| n.child(kind));
        let is_reversed = own(kind::VALUE_RANGE)
            .and_then(|r| r.u16(40))
            .map(|f| f & 0x40 != 0)
            .or_else(|| {
                let flags = own(kind::CATEGORY_RANGE)?.u16(6)?;
                Some(flags & 4 != 0)
            })
            .unwrap_or(false);
        let direction = if is_reversed { "maxMin" } else { "minMax" };
        out.push_str(&value("axId", number(axis.axes, axis.role)));
        let _ = write!(
            out,
            r#"<c:scaling>{before}<c:orientation val="{direction}"/>{after}</c:scaling>"#
        );
        out.push_str(&flag("delete", node.is_none()));
        out.push_str(&value("axPos", axis.place));
        for (id, name) in [(1, "majorGridlines"), (2, "minorGridlines")] {
            if let Some(look) = node.and_then(|n| self.axis_line(n, id)) {
                let _ = write!(out, "<c:{name}>{look}</c:{name}>");
            }
        }
        out.push_str(axis.title.as_deref().unwrap_or_default());
        let code = own(kind::NUMBER_FORMAT)
            .and_then(|f| f.u16(0))
            .and_then(|id| self.globals.looks.number_code(id));
        let _ = write!(
            out,
            r#"<c:numFmt formatCode="{}" sourceLinked="{}"/>"#,
            escape(code.as_deref().unwrap_or("General")),
            u8::from(code.is_none())
        );
        let tick = own(kind::TICK);
        let marks = tick.map(|t| t.bytes().0).unwrap_or_default();
        let mark = |at: usize, usual: u8| {
            let code = marks.get(at).copied().unwrap_or(usual);
            ["none", "in", "out", "cross"][usize::from(code.min(3))]
        };
        out.push_str(&value("majorTickMark", mark(0, 2)));
        out.push_str(&value("minorTickMark", mark(1, 0)));
        let labels = marks.get(2).copied().unwrap_or(3).min(3);
        let labels = ["none", "low", "high", "nextTo"][usize::from(labels)];
        out.push_str(&value("tickLblPos", labels));
        out.push_str(&node.and_then(|n| self.axis_line(n, 0)).unwrap_or_default());
        let font = own(kind::FONT).and_then(|f| f.u16(0));
        let is_turned = tick.and_then(|t| t.u16(24)).unwrap_or(0x20) & 0x20 == 0;
        let turn = tick.and_then(|t| t.u16(28)).filter(|_| is_turned);
        if node.is_some() {
            out.push_str(&self.text_look(font.or(self.font), turn, own(kind::TEXT_XML)));
        }
        out.push_str(&value("crossAx", number(axis.axes, axis.crosses)));
        out.push_str(&axis.crossing.to_xml());
    }

    /// The look of the axis itself or of its gridlines, by number.
    fn axis_line(&self, node: &Node<'a>, id: u16) -> Option<String> {
        let at = node
            .children
            .iter()
            .position(|n| n.record.kind == kind::AXIS_LINE && n.u16(0) == Some(id))?;
        if let Some(xml) = super::looks::shape_xml(node, id) {
            return Some(xml);
        }
        let line = node
            .children
            .get(at + 1)
            .filter(|n| n.record.kind == kind::LINE);
        // Someone can switch off the line of an axis and keep the rest.
        let is_off = id == 0 && line.and_then(|l| l.u16(8)).is_some_and(|f| f & 4 == 0);
        let look = if is_off && line.and_then(|l| l.u16(4)) == Some(5) {
            "<a:ln><a:noFill/></a:ln>".to_owned()
        } else {
            self.line(line, Usual::Chart)?
        };
        Some(format!("<c:spPr>{look}</c:spPr>"))
    }

    /// The floor and the walls of a chart with depth.
    pub fn walls(&self, out: &mut String) {
        let Some(axes) = self.chart.child(kind::AXES) else {
            return;
        };
        for (role, names) in [(1, &["floor"][..]), (0, &["sideWall", "backWall"])] {
            let look =
                axes.all(kind::AXIS)
                    .find(|a| a.u16(0) == Some(role))
                    .and_then(|axis| {
                        if let Some(xml) = super::looks::shape_xml(axis, 3) {
                            return Some(xml);
                        }
                        let at = axis.children.iter().position(|n| {
                            n.record.kind == kind::AXIS_LINE && n.u16(0) == Some(3)
                        })?;
                        Some(self.frame_parts(&axis.children[at + 1..], Usual::Plot))
                    });
            for name in names {
                let look = look.as_deref().unwrap_or_default();
                let _ = write!(out, r#"<c:{name}><c:thickness val="0"/>{look}</c:{name}>"#);
            }
        }
    }
}

struct Axis<'n, 'a> {
    node: Option<&'n Node<'a>>,
    role: Role,
    axes: usize,
    place: &'static str,
    title: Option<String>,
    crossing: Crossing,
    crosses: Role,
    is_between: bool,
}

fn display_units(node: &Node<'_>) -> Option<String> {
    const NAMES: [&str; 9] = [
        "hundreds",
        "thousands",
        "tenThousands",
        "hundredThousands",
        "millions",
        "tenMillions",
        "hundredMillions",
        "billions",
        "trillions",
    ];
    let mut b = node.bytes();
    b.skip(4)?;
    let kind = b.i16()?;
    let own = b.f64()?;
    let has_label = b.u16()? & 2 != 0;
    let unit = match usize::try_from(kind) {
        Ok(0) => return None,
        Ok(kind) => value("builtInUnit", NAMES.get(kind - 1)?),
        Err(_) if own.is_finite() && own > 0.0 => value("custUnit", own),
        Err(_) => return None,
    };
    let label = if has_label {
        "<c:dispUnitsLbl><c:layout/></c:dispUnitsLbl>"
    } else {
        ""
    };
    Some(format!("<c:dispUnits>{unit}{label}</c:dispUnits>"))
}
