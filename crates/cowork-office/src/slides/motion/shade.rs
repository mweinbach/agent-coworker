//! The transitions of PowerPoint 2010 and later, and a few older ones, that bend, break, or turn
//! the whole picture. Each row says how a file names them, so reading and writing always agree.

use crate::slides::xml::Element;

pub(super) const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
const P15: &str = "http://schemas.microsoft.com/office/powerpoint/2012/main";

/// What happens between the slides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShadeKind {
    Airplane,
    Comb,
    Conveyor,
    Crush,
    /// Two sides of a block. The other form looks at it from inside.
    Cube,
    Curtains,
    Doors,
    Drape,
    FallOver,
    Ferris,
    Flash,
    Flip,
    FlyThrough,
    Fracture,
    Gallery,
    Glitter,
    Honeycomb,
    Newsflash,
    Origami,
    PageCurl,
    Pan,
    PeelOff,
    Prestige,
    Ripple,
    /// As [`Self::Cube`], for the content alone.
    Rotate,
    Shred,
    Switch,
    Vortex,
    Warp,
    Wind,
    Window,
}

impl ShadeKind {
    /// Whether only the content moves, while one background fades into the other.
    pub fn moves_content(self) -> bool {
        matches!(
            self,
            Self::Pan
                | Self::Ferris
                | Self::Conveyor
                | Self::Rotate
                | Self::Window
                | Self::FlyThrough
        )
    }
}

/// One of these transitions with its options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shade {
    pub kind: ShadeKind,
    /// Where things move, to the right and down. For some it only says which way they lie.
    pub way: (i8, i8),
    /// Which of its forms it takes, from 0.
    pub form: u8,
}

/// An option of a transition: its attributes in the file, and what they mean.
struct Form(&'static [(&'static str, &'static str)], (i8, i8), u8);

pub(super) struct Row {
    /// Its name in edits, and the one people see.
    pub name: &'static str,
    pub label: &'static str,
    /// Seconds that it takes in PowerPoint.
    pub seconds: f32,
    kind: ShadeKind,
    /// Its element in the file.
    element: &'static str,
    /// In the order of `forms`.
    pub directions: &'static [&'static str],
    forms: &'static [Form],
}

const LEFT: (i8, i8) = (-1, 0);
const RIGHT: (i8, i8) = (1, 0);
const UP: (i8, i8) = (0, -1);
const DOWN: (i8, i8) = (0, 1);
const NONE: (i8, i8) = (0, 0);

const FROM_SIDES: &[&str] = &["from_right", "from_left"];
const FROM: &[&str] = &["from_right", "from_left", "from_top", "from_bottom"];
const LIES: &[&str] = &["vertical", "horizontal"];
const IN_OUT: &[&str] = &["in", "out"];

const PLAIN: &[Form] = &[Form(&[], NONE, 0)];
const SIDES: &[Form] = &[
    Form(&[("dir", "l")], LEFT, 0),
    Form(&[("dir", "r")], RIGHT, 0),
];
const WAYS: &[Form] = &[
    Form(&[("dir", "l")], LEFT, 0),
    Form(&[("dir", "r")], RIGHT, 0),
    Form(&[("dir", "d")], DOWN, 0),
    Form(&[("dir", "u")], UP, 0),
];
const HALVES: &[Form] = &[
    Form(&[("dir", "vert")], RIGHT, 0),
    Form(&[("dir", "horz")], DOWN, 0),
];
const DEPTH: &[Form] = &[
    Form(&[("dir", "in")], NONE, 0),
    Form(&[("dir", "out")], NONE, 1),
];

/// The four ways of a block, with the attributes that say which block it is.
macro_rules! block {
    ($form:literal, $content:literal, $inverted:literal) => {
        &[
            Form(
                &[
                    ("dir", "l"),
                    ("isContent", $content),
                    ("isInverted", $inverted),
                ],
                LEFT,
                $form,
            ),
            Form(
                &[
                    ("dir", "r"),
                    ("isContent", $content),
                    ("isInverted", $inverted),
                ],
                RIGHT,
                $form,
            ),
            Form(
                &[
                    ("dir", "d"),
                    ("isContent", $content),
                    ("isInverted", $inverted),
                ],
                DOWN,
                $form,
            ),
            Form(
                &[
                    ("dir", "u"),
                    ("isContent", $content),
                    ("isInverted", $inverted),
                ],
                UP,
                $form,
            ),
        ]
    };
}

/// A preset of PowerPoint 2013, which can only be mirrored.
macro_rules! preset {
    ($name:literal, $first:ident, $second:ident) => {
        &[
            Form(&[("prst", $name), ("invX", "0")], $first, 0),
            Form(&[("prst", $name), ("invX", "1")], $second, 0),
        ]
    };
    ($name:literal) => {
        &[Form(&[("prst", $name)], NONE, 0)]
    };
}

macro_rules! row {
    ($name:literal, $label:literal, $seconds:literal, $look:ident, $element:literal, $directions:expr, $forms:expr $(,)?) => {
        Row {
            name: $name,
            label: $label,
            seconds: $seconds,
            kind: ShadeKind::$look,
            element: $element,
            directions: $directions,
            forms: $forms,
        }
    };
}

const PRESET: &str = "p15:prstTrans";

pub(super) const ROWS: &[Row] = &[
    row!("flash", "Flash", 0.7, Flash, "p14:flash", &[], PLAIN),
    row!(
        "comb",
        "Comb",
        1.0,
        Comb,
        "p:comb",
        &["horizontal", "vertical"],
        &[
            Form(&[("dir", "horz")], RIGHT, 0),
            Form(&[("dir", "vert")], DOWN, 0),
        ]
    ),
    row!(
        "newsflash",
        "Newsflash",
        1.0,
        Newsflash,
        "p:newsflash",
        &[],
        PLAIN
    ),
    Row {
        name: "fall_over",
        label: "Fall over",
        seconds: 1.25,
        kind: ShadeKind::FallOver,
        element: PRESET,
        directions: &["left", "right"],
        forms: preset!("fallOver", LEFT, RIGHT),
    },
    Row {
        name: "drape",
        label: "Drape",
        seconds: 1.5,
        kind: ShadeKind::Drape,
        element: PRESET,
        directions: &["left", "right"],
        forms: preset!("drape", LEFT, RIGHT),
    },
    Row {
        name: "curtains",
        label: "Curtains",
        seconds: 4.0,
        kind: ShadeKind::Curtains,
        element: PRESET,
        directions: &[],
        forms: preset!("curtains"),
    },
    Row {
        name: "wind",
        label: "Wind",
        seconds: 2.0,
        kind: ShadeKind::Wind,
        element: PRESET,
        directions: &["right", "left"],
        forms: preset!("wind", RIGHT, LEFT),
    },
    Row {
        name: "prestige",
        label: "Prestige",
        seconds: 2.0,
        kind: ShadeKind::Prestige,
        element: PRESET,
        directions: &[],
        forms: preset!("prestige"),
    },
    Row {
        name: "fracture",
        label: "Fracture",
        seconds: 2.0,
        kind: ShadeKind::Fracture,
        element: PRESET,
        directions: &[],
        forms: preset!("fracture"),
    },
    Row {
        name: "crush",
        label: "Crush",
        seconds: 2.0,
        kind: ShadeKind::Crush,
        element: PRESET,
        directions: &[],
        forms: preset!("crush"),
    },
    Row {
        name: "peel_off",
        label: "Peel off",
        seconds: 1.25,
        kind: ShadeKind::PeelOff,
        element: PRESET,
        directions: &["left", "right"],
        forms: preset!("peelOff", LEFT, RIGHT),
    },
    Row {
        name: "page_curl",
        label: "Page curl",
        seconds: 1.25,
        kind: ShadeKind::PageCurl,
        element: PRESET,
        directions: &["double_left", "double_right", "single_left", "single_right"],
        forms: &[
            Form(&[("prst", "pageCurlDouble"), ("invX", "0")], LEFT, 0),
            Form(&[("prst", "pageCurlDouble"), ("invX", "1")], RIGHT, 0),
            Form(&[("prst", "pageCurlSingle"), ("invX", "0")], LEFT, 1),
            Form(&[("prst", "pageCurlSingle"), ("invX", "1")], RIGHT, 1),
        ],
    },
    Row {
        name: "airplane",
        label: "Airplane",
        seconds: 1.5,
        kind: ShadeKind::Airplane,
        element: PRESET,
        directions: &["right", "left"],
        forms: preset!("airplane", RIGHT, LEFT),
    },
    Row {
        name: "origami",
        label: "Origami",
        seconds: 3.0,
        kind: ShadeKind::Origami,
        element: PRESET,
        directions: &["left", "right"],
        forms: preset!("origami", LEFT, RIGHT),
    },
    row!(
        "ripple",
        "Ripple",
        1.4,
        Ripple,
        "p14:ripple",
        &[
            "center",
            "from_top_left",
            "from_top_right",
            "from_bottom_left",
            "from_bottom_right"
        ],
        &[
            Form(&[("dir", "center")], NONE, 0),
            Form(&[("dir", "rd")], (1, 1), 0),
            Form(&[("dir", "ld")], (-1, 1), 0),
            Form(&[("dir", "ru")], (1, -1), 0),
            Form(&[("dir", "lu")], (-1, -1), 0),
        ]
    ),
    row!(
        "honeycomb",
        "Honeycomb",
        4.0,
        Honeycomb,
        "p14:honeycomb",
        &[],
        PLAIN
    ),
    row!(
        "glitter",
        "Glitter",
        2.0,
        Glitter,
        "p14:glitter",
        &[
            "hexagon_from_right",
            "hexagon_from_left",
            "hexagon_from_top",
            "hexagon_from_bottom",
            "diamond_from_right",
            "diamond_from_left",
            "diamond_from_top",
            "diamond_from_bottom",
        ],
        &[
            Form(&[("dir", "l"), ("pattern", "hexagon")], LEFT, 0),
            Form(&[("dir", "r"), ("pattern", "hexagon")], RIGHT, 0),
            Form(&[("dir", "d"), ("pattern", "hexagon")], DOWN, 0),
            Form(&[("dir", "u"), ("pattern", "hexagon")], UP, 0),
            Form(&[("dir", "l"), ("pattern", "diamond")], LEFT, 1),
            Form(&[("dir", "r"), ("pattern", "diamond")], RIGHT, 1),
            Form(&[("dir", "d"), ("pattern", "diamond")], DOWN, 1),
            Form(&[("dir", "u"), ("pattern", "diamond")], UP, 1),
        ]
    ),
    row!("vortex", "Vortex", 4.0, Vortex, "p14:vortex", FROM, WAYS),
    row!(
        "shred",
        "Shred",
        1.4,
        Shred,
        "p14:shred",
        &["strips_in", "strips_out", "rectangles_in", "rectangles_out"],
        &[
            Form(&[("pattern", "strip"), ("dir", "in")], NONE, 0),
            Form(&[("pattern", "strip"), ("dir", "out")], NONE, 1),
            Form(&[("pattern", "rectangle"), ("dir", "in")], NONE, 2),
            Form(&[("pattern", "rectangle"), ("dir", "out")], NONE, 3),
        ]
    ),
    row!(
        "switch",
        "Switch",
        1.25,
        Switch,
        "p14:switch",
        FROM_SIDES,
        SIDES
    ),
    row!("flip", "Flip", 1.25, Flip, "p14:flip", FROM_SIDES, SIDES),
    row!(
        "gallery",
        "Gallery",
        1.6,
        Gallery,
        "p14:gallery",
        FROM_SIDES,
        SIDES
    ),
    row!(
        "cube",
        "Cube",
        1.2,
        Cube,
        "p14:prism",
        FROM,
        block!(0, "0", "0")
    ),
    row!("doors", "Doors", 1.4, Doors, "p14:doors", LIES, HALVES),
    row!(
        "box",
        "Box",
        1.6,
        Cube,
        "p14:prism",
        FROM,
        block!(1, "0", "1")
    ),
    row!(
        "warp",
        "Zoom and fade",
        0.8,
        Warp,
        "p14:warp",
        IN_OUT,
        DEPTH
    ),
    row!("pan", "Pan", 1.0, Pan, "p14:pan", FROM, WAYS),
    row!(
        "ferris",
        "Ferris wheel",
        1.6,
        Ferris,
        "p14:ferris",
        FROM_SIDES,
        SIDES
    ),
    row!(
        "conveyor",
        "Conveyor",
        1.6,
        Conveyor,
        "p14:conveyor",
        FROM_SIDES,
        SIDES
    ),
    row!(
        "rotate",
        "Rotate",
        1.6,
        Rotate,
        "p14:prism",
        FROM,
        block!(0, "1", "0")
    ),
    row!("window", "Window", 1.6, Window, "p14:window", LIES, HALVES),
    row!(
        "orbit",
        "Orbit",
        1.6,
        Rotate,
        "p14:prism",
        FROM,
        block!(1, "1", "1")
    ),
    row!(
        "fly_through",
        "Fly through",
        0.8,
        FlyThrough,
        "p14:flythrough",
        &["in", "out", "in_with_bounce", "out_with_bounce"],
        &[
            Form(&[("dir", "in"), ("hasBounce", "0")], NONE, 0),
            Form(&[("dir", "out"), ("hasBounce", "0")], NONE, 1),
            Form(&[("dir", "in"), ("hasBounce", "1")], NONE, 2),
            Form(&[("dir", "out"), ("hasBounce", "1")], NONE, 3),
        ]
    ),
];

impl Row {
    pub fn moves_content(&self) -> bool {
        self.kind.moves_content()
    }
}

/// The value of an attribute, also when the file leaves it out.
fn value<'e>(e: &'e Element, name: &str) -> &'e str {
    match (e.attr(name), name) {
        (Some("true"), _) => "1",
        (Some("false"), _) => "0",
        (Some(value), _) => value,
        (None, "dir") => match e.local() {
            "doors" | "window" | "comb" => "horz",
            "ripple" => "center",
            "shred" => "in",
            "warp" | "flythrough" => "out",
            _ => "l",
        },
        (None, "pattern") if e.is("shred") => "strip",
        (None, "pattern") => "diamond",
        _ => "0",
    }
}

/// The transition that an element stands for, with its name and direction.
pub(super) fn read(e: &Element) -> Option<(Shade, &'static str, Option<&'static str>)> {
    let own = |row: &&Row| {
        row.element
            .split_once(':')
            .is_some_and(|(_, name)| e.is(name))
    };
    ROWS.iter().filter(own).find_map(|row| {
        let fits = |form: &Form| form.0.iter().all(|(name, to)| value(e, name) == *to);
        let at = row.forms.iter().position(fits).or_else(|| {
            // A direction from a later version. A preset or block is only itself.
            let is_open = !matches!(row.element, PRESET | "p14:prism");
            is_open.then_some(0)
        })?;
        let Form(_, way, form) = row.forms[at];
        let shade = Shade {
            kind: row.kind,
            way,
            form,
        };
        Some((shade, row.name, row.directions.get(at).copied()))
    })
}

/// The element for a name and direction from [`ROWS`].
pub(super) fn element(name: &str, direction: &str) -> Option<Element> {
    let row = ROWS.iter().find(|row| row.name == name)?;
    let at = row.directions.iter().position(|d| *d == direction);
    let Form(attrs, ..) = row.forms[at.unwrap_or(0)];
    let mut out = Element::new(row.element);
    match row.element.split_once(':') {
        Some(("p14", _)) => out.set("xmlns:p14", P14),
        Some(("p15", _)) => out.set("xmlns:p15", P15),
        _ => {}
    }
    for (name, to) in attrs {
        // What is off by itself stays out of the file.
        if !(*to == "0" && matches!(*name, "invX" | "isContent" | "isInverted" | "hasBounce")) {
            out.set(name, *to);
        }
    }
    Some(out)
}

/// How long a transition usually takes, in seconds.
pub(super) fn seconds(name: &str) -> Option<f32> {
    let row = ROWS.iter().find(|row| row.name == name)?;
    Some(row.seconds)
}
