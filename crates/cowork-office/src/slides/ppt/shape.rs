//! The shapes of one drawing, as the file stores them.

use std::collections::HashMap;

use super::props::{Look, Props, id};
use super::record::Record;

const GROUP: u16 = 0xf003;
const SHAPE: u16 = 0xf004;
const RULES: u16 = 0xf005;
const GROUP_SPACE: u16 = 0xf009;
const SHAPE_ATOM: u16 = 0xf00a;
const OPTIONS: u16 = 0xf00b;
const TEXT_BOX: u16 = 0xf00d;
const CHILD_ANCHOR: u16 = 0xf00f;
const CLIENT_ANCHOR: u16 = 0xf010;
const CLIENT_DATA: u16 = 0xf011;
const CONNECTION: u16 = 0xf012;
const OPTIONS_2: u16 = 0xf121;
const OPTIONS_3: u16 = 0xf122;

/// How deep groups may be nested. The .pptx reader has a limit of its own.
const MAX_DEPTH: usize = 24;

/// Left, top, right, and bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Places far outside of any slide are cut here, so that sums stay in range.
const FAR: i32 = 1_000_000;

impl Area {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let near = |v: i32| v.clamp(-FAR, FAR);
        let (left, top, right, bottom) = (near(left), near(top), near(right), near(bottom));
        Self {
            left: left.min(right),
            top: top.min(bottom),
            right: left.max(right),
            bottom: top.max(bottom),
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// The same middle with the sides swapped.
    fn turned(&self) -> Self {
        let (x, y) = (self.left + self.right, self.top + self.bottom);
        let (w, h) = (self.width(), self.height());
        let (left, top) = ((x - h) / 2, (y - w) / 2);
        Self {
            left,
            top,
            right: left + h,
            bottom: top + w,
        }
    }

    pub fn is_near(&self, other: &Self) -> bool {
        [
            (self.left, other.left),
            (self.top, other.top),
            (self.right, other.right),
            (self.bottom, other.bottom),
        ]
        .iter()
        .all(|(a, b)| a.abs_diff(*b) <= 1)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Shape<'a> {
    pub id: u32,
    pub kind: u16,
    flags: u32,
    pub props: Props<'a>,
    anchor: Option<Area>,
    /// The place of the shape as the program that wrote the file stores it.
    pub client_anchor: Option<Record<'a>>,
    /// What the places of a group's members are measured in.
    pub space: Option<Area>,
    pub client: Option<Record<'a>>,
    pub text: Option<Record<'a>>,
}

impl<'a> Shape<'a> {
    fn read(record: Record<'a>) -> Self {
        let mut out = Self::default();
        for part in record.children() {
            match part.kind {
                SHAPE_ATOM => {
                    out.kind = part.instance;
                    out.id = part.u32(0).unwrap_or(0);
                    out.flags = part.u32(4).unwrap_or(0);
                }
                GROUP_SPACE => out.space = wide_area(part),
                OPTIONS | OPTIONS_2 | OPTIONS_3 => out.props.read(part),
                CHILD_ANCHOR => out.anchor = wide_area(part),
                CLIENT_ANCHOR => {
                    out.anchor = client_area(part);
                    out.client_anchor = Some(part);
                }
                CLIENT_DATA => out.client = Some(part),
                TEXT_BOX => out.text = Some(part),
                _ => {}
            }
        }
        out
    }

    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    pub fn is_background(&self) -> bool {
        self.has(0x400)
    }

    pub fn is_deleted(&self) -> bool {
        self.has(0x8)
    }

    pub fn flips(&self) -> (bool, bool) {
        (self.has(0x40), self.has(0x80))
    }

    /// Degrees clockwise.
    pub fn rotation(&self) -> f64 {
        self.props
            .get(id::ROTATION)
            .map_or(0.0, super::props::fixed)
            .rem_euclid(360.0)
    }

    /// Where the shape is before it is turned.
    pub fn area(&self) -> Option<Area> {
        let area = self.anchor?;
        // Shapes on their side are stored as they look then.
        let is_sideways = matches!(self.rotation(), 45.0..135.0 | 225.0..315.0);
        Some(if is_sideways { area.turned() } else { area })
    }

    pub fn client_child(&self, kind: u16) -> Option<Record<'a>> {
        self.client?.child(kind)
    }
}

fn wide_area(record: Record<'_>) -> Option<Area> {
    let side = |i: usize| record.i32(i * 4);
    Some(Area::new(side(0)?, side(1)?, side(2)?, side(3)?))
}

/// Shapes directly on a slide store the top first, in short or long numbers.
fn client_area(record: Record<'_>) -> Option<Area> {
    let is_long = record.data.len() >= 16;
    let side = |i: usize| {
        if is_long {
            record.i32(i * 4)
        } else {
            record.i16(i * 2).map(i32::from)
        }
    };
    Some(Area::new(side(1)?, side(0)?, side(2)?, side(3)?))
}

pub enum Item<'a> {
    Shape(Shape<'a>),
    Group(Shape<'a>, Vec<Item<'a>>),
}

impl<'a> Item<'a> {
    pub fn shape(&self) -> &Shape<'a> {
        match self {
            Self::Shape(shape) | Self::Group(shape, _) => shape,
        }
    }
}

/// The two ends of a connector: the shape and which of its places it holds on to.
pub type Ends = [Option<(u32, u32)>; 2];

#[derive(Default)]
pub struct Drawing<'a> {
    pub items: Vec<Item<'a>>,
    pub background: Option<Shape<'a>>,
    pub ends: HashMap<u32, Ends>,
}

impl<'a> Drawing<'a> {
    /// Reads the drawing of a slide. `spend` says when the file has too many shapes.
    pub fn read(slide: Record<'a>, spend: &dyn Fn(usize) -> bool) -> Self {
        match slide.child(1036).and_then(|d| d.child(0xf002)) {
            Some(drawing) => Self::of(drawing, spend),
            None => Self::default(),
        }
    }

    /// Reads the container that every program keeps its shapes in.
    pub fn of(drawing: Record<'a>, spend: &dyn Fn(usize) -> bool) -> Self {
        let mut out = Self::default();
        for part in drawing.children() {
            match part.kind {
                GROUP => out.items = members(part, 0, spend).1,
                SHAPE => {
                    let shape = Shape::read(part);
                    if shape.is_background() {
                        out.background = Some(shape);
                    }
                }
                RULES => {
                    for rule in part.named(CONNECTION) {
                        let end = |shape: usize, site: usize| {
                            Some((rule.u32(shape)?, rule.u32(site)?))
                                .filter(|(shape, site)| *shape != 0 && *site != u32::MAX)
                        };
                        if let Some(connector) = rule.u32(12) {
                            out.ends.insert(connector, [end(4, 16), end(8, 20)]);
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Visits every shape, groups before their members.
    pub fn each<'d>(&'d self, visit: &mut dyn FnMut(&'d Shape<'a>)) {
        fn walk<'d, 'a>(items: &'d [Item<'a>], visit: &mut dyn FnMut(&'d Shape<'a>)) {
            for item in items {
                visit(item.shape());
                if let Item::Group(_, members) = item {
                    walk(members, visit);
                }
            }
        }
        walk(&self.items, visit);
    }
}

fn members<'a>(
    group: Record<'a>,
    depth: usize,
    spend: &dyn Fn(usize) -> bool,
) -> (Shape<'a>, Vec<Item<'a>>) {
    let mut own = None;
    let mut items = Vec::new();
    for part in group.children() {
        if !spend(4) {
            break;
        }
        match part.kind {
            // The first shape of a group stands for the group.
            SHAPE if own.is_none() => own = Some(Shape::read(part)),
            SHAPE => {
                let shape = Shape::read(part);
                if !shape.is_deleted() {
                    items.push(Item::Shape(shape));
                }
            }
            GROUP if depth < MAX_DEPTH => {
                let (shape, inner) = members(part, depth + 1, spend);
                items.push(Item::Group(shape, inner));
            }
            _ => {}
        }
    }
    (own.unwrap_or_default(), items)
}

/// Finds the shapes that others follow.
pub struct Masters<'m, 'a> {
    shapes: HashMap<u32, &'m Shape<'a>>,
    defaults: &'m Props<'a>,
}

impl<'m, 'a> Masters<'m, 'a> {
    pub fn of(drawings: &[&'m Drawing<'a>], defaults: &'m Props<'a>) -> Self {
        let mut shapes = HashMap::new();
        for drawing in drawings {
            drawing.each(&mut |shape| {
                shapes.entry(shape.id).or_insert(shape);
            });
        }
        Self { shapes, defaults }
    }

    pub fn of_shape(&self, shape: &Shape<'a>) -> Option<&'m Shape<'a>> {
        self.shapes
            .get(&shape.props.get(id::MASTER_SHAPE)?)
            .copied()
    }

    pub fn look<'p>(&'p self, shape: &'p Shape<'a>) -> Look<'p, 'a> {
        let mut layers = vec![&shape.props];
        let mut next = self.of_shape(shape);
        while let Some(master) = next.filter(|_| layers.len() < 4) {
            layers.push(&master.props);
            next = self.of_shape(master);
        }
        layers.push(self.defaults);
        Look {
            layers,
            palette: &[],
        }
    }
}
