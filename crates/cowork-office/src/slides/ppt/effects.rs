//! Animations as PowerPoint 97 and 2000 store them: one effect for each shape. They become the
//! steps that later versions make for the same effects.

use std::fmt::Write as _;
use std::rc::Rc;

use super::motion::{Cast, Paragraph};
use super::props::Color;
use super::record::Record;
use super::shape::Shape;
use super::sheet::{Role, kind_of_place};
use super::timeline::paragraphs_xml;
use crate::slides::xml::escape;

const INFO: u16 = 4116;
const INFO_ATOM: u16 = 4081;
const FOLLOWS_MASTER: i16 = -2;
/// The effect that stands for any of the others.
const RANDOM: u8 = 1;
/// What a random effect can be: the number of an effect and its direction.
const LOTS: [(u8, u8); 14] = [
    (2, 1),
    (3, 0),
    (5, 0),
    (8, 1),
    (9, 7),
    (10, 2),
    (11, 0),
    (12, 3),
    (12, 16),
    (12, 28),
    (13, 3),
    (17, 0),
    (19, 0),
    (26, 4),
];
/// The build of a shape that does what its master does.
const LIKE_MASTER: u8 = 0xfe;
const MAX_STEPS: usize = 5_000;

const ON_PREVIOUS: &str = r#"<p:prevCondLst><p:cond evt="onPrev" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:prevCondLst>"#;
const ON_NEXT: &str = r#"<p:nextCondLst><p:cond evt="onNext" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:nextCondLst>"#;

/// How a shape comes in.
struct Entrance {
    /// The number of the effect and of its direction in later versions.
    preset: (u8, u16),
    /// In milliseconds.
    length: u32,
    filter: Option<String>,
    /// Properties with their first and last value.
    moves: Vec<(&'static str, String, &'static str)>,
    /// Properties that follow a formula.
    curves: Vec<(&'static str, &'static str)>,
    /// The shape is gone again at the end.
    is_brief: bool,
}

impl Entrance {
    fn new(preset: u8, direction: u16, length: u32) -> Self {
        Self {
            preset: (preset, direction),
            length,
            filter: None,
            moves: Vec::new(),
            curves: Vec::new(),
            is_brief: false,
        }
    }

    fn filter(preset: u8, direction: u16, length: u32, filter: &str) -> Self {
        Self {
            filter: Some(filter.into()),
            ..Self::new(preset, direction, length)
        }
    }

    fn moving(mut self, name: &'static str, from: impl Into<String>, to: &'static str) -> Self {
        self.moves.push((name, from.into(), to));
        self
    }

    fn of(effect: u8, turn: u8) -> Option<Self> {
        let line = |across: u8| if turn == across { 10 } else { 5 };
        Some(match effect {
            0 => Self::new(1, 0, 1),
            5 => Self::filter(9, 0, 500, "dissolve"),
            2 if turn == 0 => Self::filter(3, 5, 500, "blinds(vertical)"),
            2 => Self::filter(3, 10, 500, "blinds(horizontal)"),
            3 if turn == 0 => Self::filter(5, line(0), 500, "checkerboard(across)"),
            3 => Self::filter(5, line(0), 500, "checkerboard(down)"),
            6 => Self::filter(10, 0, 500, "fade"),
            8 if turn == 0 => Self::filter(14, line(0), 500, "randombar(horizontal)"),
            8 => Self::filter(14, line(0), 500, "randombar(vertical)"),
            9 => match turn {
                4 => Self::filter(18, 9, 500, "strips(upLeft)"),
                5 => Self::filter(18, 3, 500, "strips(upRight)"),
                7 => Self::filter(18, 6, 500, "strips(downRight)"),
                _ => Self::filter(18, 12, 500, "strips(downLeft)"),
            },
            // The later names say where the wipe starts.
            10 => match turn {
                0 => Self::filter(22, 2, 500, "wipe(right)"),
                1 => Self::filter(22, 4, 500, "wipe(down)"),
                3 => Self::filter(22, 1, 500, "wipe(up)"),
                _ => Self::filter(22, 8, 500, "wipe(left)"),
            },
            11 if turn == 0 => Self::filter(4, 32, 500, "box(out)"),
            11 => Self::filter(4, 16, 500, "box(in)"),
            12 => Self::flight(turn)?,
            13 => match turn {
                0 => Self::filter(16, 42, 500, "barn(outHorizontal)"),
                1 => Self::filter(16, 26, 500, "barn(inHorizontal)"),
                2 => Self::filter(16, 37, 500, "barn(outVertical)"),
                _ => Self::filter(16, 21, 500, "barn(inVertical)"),
            },
            14 => Self {
                is_brief: true,
                ..Self::new(11, 0, [300, 750, 1_500][usize::from(turn.min(2))])
            },
            17 => Self::filter(8, 32, 1_000, "diamond(out)"),
            18 => Self::filter(13, 32, 1_000, "plus(out)"),
            19 => Self::filter(20, 0, 1_000, "wedge"),
            26 => {
                let spokes = match turn {
                    0 | 1 => 1,
                    2..=4 => turn,
                    _ => 8,
                };
                Self::filter(21, spokes.into(), 1_000, &format!("wheel({spokes})"))
            }
            27 => Self::filter(6, 32, 1_000, "circle(out)"),
            _ => return None,
        })
    }

    /// The effects that move, stretch, or turn the shape.
    fn flight(turn: u8) -> Option<Self> {
        /// The sides that numbers of directions are made of.
        const TOP: u16 = 1;
        const RIGHT: u16 = 2;
        const BOTTOM: u16 = 4;
        const LEFT: u16 = 8;
        let across = |out: Self, side: u16| match side & (LEFT | RIGHT) {
            LEFT => out.moving("ppt_x", "0-#ppt_w/2", "#ppt_x"),
            RIGHT => out.moving("ppt_x", "1+#ppt_w/2", "#ppt_x"),
            _ => out.moving("ppt_x", "#ppt_x", "#ppt_x"),
        };
        let down = |out: Self, side: u16| match side & (TOP | BOTTOM) {
            TOP => out.moving("ppt_y", "0-#ppt_h/2", "#ppt_y"),
            BOTTOM => out.moving("ppt_y", "1+#ppt_h/2", "#ppt_y"),
            _ => out.moving("ppt_y", "#ppt_y", "#ppt_y"),
        };
        let size = |out: Self, by: &str| {
            let first = |side: &str| match by {
                "0" => "0".to_owned(),
                _ => format!("{by}*#{side}"),
            };
            let (w, h) = (first("ppt_w"), first("ppt_h"));
            out.moving("ppt_w", w, "#ppt_w")
                .moving("ppt_h", h, "#ppt_h")
        };
        let sides = [
            LEFT,
            TOP,
            RIGHT,
            BOTTOM,
            TOP | LEFT,
            TOP | RIGHT,
            BOTTOM | LEFT,
            BOTTOM | RIGHT,
        ];
        Some(match turn {
            0..=7 => {
                let side = sides[usize::from(turn)];
                down(across(Self::new(2, side, 500), side), side)
            }
            8 => Self::filter(12, LEFT, 500, "wipe(right)").moving(
                "ppt_x",
                "#ppt_x-#ppt_w*1.125000",
                "#ppt_x",
            ),
            9 => Self::filter(12, BOTTOM, 500, "wipe(up)").moving(
                "ppt_y",
                "#ppt_y+#ppt_h*1.125000",
                "#ppt_y",
            ),
            10 => Self::filter(12, RIGHT, 500, "wipe(left)").moving(
                "ppt_x",
                "#ppt_x+#ppt_w*1.125000",
                "#ppt_x",
            ),
            11 => Self::filter(12, TOP, 500, "wipe(down)").moving(
                "ppt_y",
                "#ppt_y-#ppt_h*1.125000",
                "#ppt_y",
            ),
            12..=15 => {
                let side = sides[usize::from(turn - 12)];
                down(across(Self::new(7, side, 5_000), side), side)
            }
            16 => size(Self::new(23, 16, 500), "0"),
            17 => size(Self::new(23, 272, 500), "2/3"),
            18 => size(Self::new(23, 32, 500), "4"),
            19 => size(Self::new(23, 288, 500), "4/3"),
            20 => size(Self::new(23, 528, 500), "0")
                .moving("ppt_x", "0.5", "#ppt_x")
                .moving("ppt_y", "0.5", "#ppt_y"),
            21 => size(Self::new(23, 36, 500), "4")
                .moving("ppt_x", "0.5", "#ppt_x")
                .moving("ppt_y", "1+2*#ppt_h", "#ppt_y"),
            22..=26 => {
                let (side, axis, place) = match turn {
                    22 => (10, "ppt_w", None),
                    23 => (LEFT, "ppt_w", Some(("ppt_x", "#ppt_x-#ppt_w/2", "#ppt_x"))),
                    24 => (TOP, "ppt_h", Some(("ppt_y", "#ppt_y-#ppt_h/2", "#ppt_y"))),
                    25 => (RIGHT, "ppt_w", Some(("ppt_x", "#ppt_x+#ppt_w/2", "#ppt_x"))),
                    _ => (
                        BOTTOM,
                        "ppt_h",
                        Some(("ppt_y", "#ppt_y+#ppt_h/2", "#ppt_y")),
                    ),
                };
                let full = if axis == "ppt_w" { "#ppt_w" } else { "#ppt_h" };
                let out = Self::new(17, side, 500).moving(axis, "0", full);
                match place {
                    Some((name, from, to)) => out.moving(name, from, to),
                    None => out,
                }
            }
            27 => Self {
                curves: vec![("ppt_w", "#ppt_w*sin(2.5*pi*$)")],
                ..Self::new(19, 10, 5_000)
            }
            .moving("ppt_h", "#ppt_h", "#ppt_h"),
            28 => Self {
                curves: vec![
                    (
                        "ppt_x",
                        "#ppt_x+(cos(-2*pi*(1-$))*-#ppt_x-sin(-2*pi*(1-$))*(1-#ppt_y))*(1-$)",
                    ),
                    (
                        "ppt_y",
                        "#ppt_y+(sin(-2*pi*(1-$))*-#ppt_x+cos(-2*pi*(1-$))*(1-#ppt_y))*(1-$)",
                    ),
                ],
                ..size(Self::new(15, 0, 1_000), "0")
            },
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
enum Start {
    Click,
    With,
    /// By itself, this many milliseconds after the effect before it.
    After(u32),
}

enum Act {
    Enter(Rc<Entrance>),
    /// Plays the sound or movie of the shape.
    Play,
}

struct Step<'e> {
    start: Start,
    /// The `p:tgtEl` element.
    target: String,
    act: Act,
    info: &'e Info,
}

/// The animation settings of one shape.
struct Info {
    /// Whether the order is its own, and its place in it.
    order: (bool, i16),
    old_id: u32,
    new_id: u32,
    dim: Option<Color>,
    flags: u32,
    /// The link to the sound and its name.
    sound: Option<(String, String)>,
    delay: u32,
    build: u8,
    entrance: Option<Rc<Entrance>>,
    after: u8,
    by_part: u8,
    has_text: bool,
}

impl Info {
    fn read(cast: &Cast<'_, '_, '_>, shape: &Shape<'_>) -> Option<Self> {
        let own: Record<'_> = shape.client_child(INFO)?.child(INFO_ATOM)?;
        let new_id = cast.sheet.shown_id(shape.id)?;
        // What a shape takes over from its master is written on the slide, since other shapes of
        // the same kind may not follow the master.
        let follows = own.i16(16)? == FOLLOWS_MASTER || own.u8(20)? == LIKE_MASTER;
        let atom = if follows {
            let mut master = cast.sheet.masters.of_shape(shape);
            let mut found = None;
            for _ in 0..4 {
                let Some(shape) = master else { break };
                let atom = shape.client_child(INFO).and_then(|e| e.child(INFO_ATOM));
                found = atom.filter(|a| a.u8(20) != Some(LIKE_MASTER));
                if found.is_some() {
                    break;
                }
                master = cast.sheet.masters.of_shape(shape);
            }
            // Without an effect there, nothing moves here.
            found?
        } else {
            own
        };
        // The effects of the master come first.
        let order = match own.i16(16)? {
            FOLLOWS_MASTER => (false, atom.i16(16)?),
            order => (true, order),
        };
        let build = atom.u8(20)?;
        let flags = atom.u32(4)?;
        let (effect, turn) = match atom.u8(21)? {
            // PowerPoint takes another one in each show. Here each shape has its own.
            RANDOM => LOTS[shape.id as usize % LOTS.len()],
            effect => (effect, atom.u8(22)?),
        };
        let entrance = (build != 0).then(|| {
            Entrance::of(effect, turn).unwrap_or_else(|| {
                cast.lose();
                Entrance::new(1, 0, 1)
            })
        });
        let sound = (flags >> 4 & 3 != 0).then(|| atom.u32(8)).flatten();
        Some(Self {
            order,
            old_id: shape.id,
            new_id,
            dim: Color::of_text(atom.u32(0)?),
            flags,
            sound: sound.and_then(|n| cast.sheet.book.sound(cast.sheet.part, n)),
            delay: atom.i32(12)?.clamp(0, 86_399_000).cast_unsigned(),
            build,
            entrance: entrance.map(Rc::new),
            has_text: cast.has_text(shape.id),
            after: atom.u8(23)?,
            by_part: atom.u8(24)?,
        })
    }

    fn has(&self, pair: u32) -> bool {
        self.flags >> (pair * 2) & 3 != 0
    }

    fn start(&self) -> Start {
        if self.has(1) {
            Start::After(self.delay)
        } else {
            Start::Click
        }
    }

    /// How deep a paragraph can be and still come in by itself.
    fn levels(&self) -> usize {
        match self.build {
            2..=6 => usize::from(self.build - 1),
            _ => 0,
        }
    }
}

pub fn to_xml(cast: &Cast<'_, '_, '_>) -> Option<String> {
    let mut all: Vec<Info> = cast
        .shapes
        .iter()
        // What the placeholders of a master do is written on the slides whose shapes follow them.
        .filter(|shape| cast.sheet.role == Role::Slide || kind_of_place(shape).is_none())
        .filter_map(|shape| Info::read(cast, shape))
        .collect();
    all.sort_by_key(|info| info.order);
    let mut steps = Vec::new();
    for info in &all {
        if steps.len() > MAX_STEPS || !cast.sheet.book.spend(4) {
            cast.lose();
            break;
        }
        add_steps(cast, info, &mut steps);
    }
    if steps.is_empty() {
        return None;
    }
    let builds: String = all
        .iter()
        .filter(|i| i.entrance.is_some() && i.has_text)
        .map(build_xml)
        .collect();
    let builds = if builds.is_empty() {
        builds
    } else {
        format!("<p:bldLst>{builds}</p:bldLst>")
    };
    let mut ids = Ids(2);
    let clicks = clicks_xml(&steps, &mut ids);
    let mut players = String::new();
    for step in steps.iter().filter(|s| matches!(s.act, Act::Play)) {
        if let Some(name) = cast.player(step.info.old_id) {
            let _ = write!(
                players,
                r#"<p:{name}><p:cMediaNode vol="80000"><p:cTn id="{}" fill="hold" display="0"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst></p:cTn>{}</p:cMediaNode></p:{name}>"#,
                ids.next(),
                step.target
            );
        }
    }
    Some(format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{clicks}</p:childTnLst></p:cTn>{ON_PREVIOUS}{ON_NEXT}</p:seq>{players}</p:childTnLst></p:cTn></p:par></p:tnLst>{builds}</p:timing>"#
    ))
}

fn build_xml(info: &Info) -> String {
    let mut attrs = format!(r#"spid="{}" grpId="0""#, info.new_id);
    if info.levels() > 0 {
        let _ = write!(attrs, r#" build="p" bldLvl="{}""#, info.levels());
    }
    if info.has(7) {
        attrs.push_str(r#" animBg="1""#);
    }
    if info.has(0) {
        attrs.push_str(r#" rev="1""#);
    }
    format!("<p:bldP {attrs}/>")
}

fn add_steps<'e>(cast: &Cast<'_, '_, '_>, info: &'e Info, steps: &mut Vec<Step<'e>>) {
    let target = |inner: &str| {
        format!(
            r#"<p:tgtEl><p:spTgt spid="{}">{inner}</p:spTgt></p:tgtEl>"#,
            info.new_id
        )
    };
    let mut start = info.start();
    if let Some(entrance) = &info.entrance {
        let mut add = |start, target| {
            steps.push(Step {
                start,
                target,
                act: Act::Enter(entrance.clone()),
                info,
            });
        };
        let all = if info.levels() > 0 {
            cast.paragraphs(info.old_id)
        } else {
            Rc::default()
        };
        let blocks = blocks(&all, info.levels(), info.has(0));
        if blocks.is_empty() {
            add(start, target(""));
        } else {
            if info.has(7) {
                add(start, target("<p:bg/>"));
                // The first words come in together with what is behind them.
                start = Start::With;
            }
            for block in blocks.iter().take(MAX_STEPS) {
                for at in block {
                    add(start, target(&paragraphs_xml(*at, *at)));
                    start = Start::With;
                }
                start = info.start();
            }
        }
        start = Start::After(0);
    }
    if info.has(4) && cast.player(info.old_id).is_some() {
        steps.push(Step {
            start,
            target: target(""),
            act: Act::Play,
            info,
        });
    }
}

/// The paragraphs that come in together. Empty ones have nothing to show.
fn blocks(all: &[Paragraph], levels: usize, is_reversed: bool) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (at, (range, level)) in all.iter().enumerate() {
        if range.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(block) if *level >= levels => block.push(at),
            _ => out.push(vec![at]),
        }
    }
    if is_reversed {
        out.reverse();
    }
    out
}

struct Ids(u32);

impl Ids {
    fn next(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }
}

/// The steps in groups: what each click starts, and in it what runs at the same time.
fn clicks_xml(steps: &[Step<'_>], ids: &mut Ids) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < steps.len() {
        let click = ids.next();
        // Only the first group can start without a click.
        let alone = if matches!(steps[at].start, Start::Click) {
            ""
        } else {
            r#"<p:cond evt="onBegin" delay="0"><p:tn val="2"/></p:cond>"#
        };
        let _ = write!(
            out,
            r#"<p:par><p:cTn id="{click}" fill="hold"><p:stCondLst><p:cond delay="indefinite"/>{alone}</p:stCondLst><p:childTnLst>"#
        );
        let mut time = 0;
        loop {
            let _ = write!(
                out,
                r#"<p:par><p:cTn id="{}" fill="hold"><p:stCondLst><p:cond delay="{time}"/></p:stCondLst><p:childTnLst>"#,
                ids.next()
            );
            let mut length = 0;
            loop {
                length = length.max(step_xml(&steps[at], ids, &mut out));
                at += 1;
                if !matches!(steps.get(at), Some(s) if matches!(s.start, Start::With)) {
                    break;
                }
            }
            out.push_str("</p:childTnLst></p:cTn></p:par>");
            time += length;
            if !matches!(steps.get(at), Some(s) if matches!(s.start, Start::After(_))) {
                break;
            }
        }
        out.push_str("</p:childTnLst></p:cTn></p:par>");
    }
    out
}

/// Writes one effect and returns how long it takes with the time before it.
fn step_xml(step: &Step<'_>, ids: &mut Ids, out: &mut String) -> u32 {
    let id = ids.next();
    let (role, delay) = match step.start {
        Start::Click => ("clickEffect", 0),
        Start::With => ("withEffect", 0),
        Start::After(delay) => ("afterEffect", delay),
    };
    let target = &step.target;
    let begin = format!(r#"<p:stCondLst><p:cond delay="{delay}"/></p:stCondLst>"#);
    let entrance = match &step.act {
        Act::Enter(entrance) => entrance,
        Act::Play => {
            let _ = write!(
                out,
                r#"<p:par><p:cTn id="{id}" presetID="1" presetClass="mediacall" presetSubtype="0" fill="hold" nodeType="{role}">{begin}<p:childTnLst><p:cmd type="call" cmd="playFrom(0.0)"><p:cBhvr><p:cTn id="{}" dur="1" fill="hold"/>{target}</p:cBhvr></p:cmd></p:childTnLst></p:cTn></p:par>"#,
                ids.next()
            );
            return delay + 1;
        }
    };
    let (preset, direction) = entrance.preset;
    let fill = if entrance.is_brief {
        ""
    } else {
        r#" fill="hold""#
    };
    let group = if step.info.has_text {
        r#" grpId="0""#
    } else {
        ""
    };
    let parts = match step.info.by_part {
        1 => r#"<p:iterate type="wd"><p:tmPct val="10000"/></p:iterate>"#,
        2 => r#"<p:iterate type="lt"><p:tmPct val="10000"/></p:iterate>"#,
        _ => "",
    };
    let _ = write!(
        out,
        r#"<p:par><p:cTn id="{id}" presetID="{preset}" presetClass="entr" presetSubtype="{direction}"{fill}{group} nodeType="{role}">{begin}{parts}<p:childTnLst>"#
    );
    let shown = if entrance.is_brief {
        entrance.length
    } else {
        1
    };
    let _ = write!(
        out,
        r#"<p:set><p:cBhvr><p:cTn id="{}" dur="{shown}"{fill}><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn>{target}<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set>"#,
        ids.next()
    );
    let length = entrance.length;
    if let Some(filter) = &entrance.filter {
        let _ = write!(
            out,
            r#"<p:animEffect transition="in" filter="{filter}"><p:cBhvr><p:cTn id="{}" dur="{length}"/>{target}</p:cBhvr></p:animEffect>"#,
            ids.next()
        );
    }
    let mut change = |name: &str, from: &str, formula: &str, to: &str| {
        let _ = write!(
            out,
            r#"<p:anim calcmode="lin" valueType="num"><p:cBhvr additive="base"><p:cTn id="{}" dur="{length}" fill="hold"/>{target}<p:attrNameLst><p:attrName>{name}</p:attrName></p:attrNameLst></p:cBhvr><p:tavLst><p:tav tm="0"{formula}><p:val>{from}</p:val></p:tav><p:tav tm="100000"><p:val>{to}</p:val></p:tav></p:tavLst></p:anim>"#,
            ids.next()
        );
    };
    for (name, from, to) in &entrance.moves {
        change(name, &value_xml(from), "", &value_xml(to));
    }
    for (name, formula) in &entrance.curves {
        let formula = format!(r#" fmla="{formula}""#);
        change(name, &value_xml("0"), &formula, &value_xml("1"));
    }
    out.push_str("</p:childTnLst>");
    out.push_str(&more_xml(step, id));
    out.push_str("</p:cTn></p:par>");
    delay + length
}

fn value_xml(value: &str) -> String {
    if value.parse::<f32>().is_ok() {
        format!(r#"<p:fltVal val="{value}"/>"#)
    } else {
        format!(r#"<p:strVal val="{value}"/>"#)
    }
}

/// What an effect brings along: its sound, and what happens to the shape after it.
fn more_xml(step: &Step<'_>, id: u32) -> String {
    let info = step.info;
    let target = &step.target;
    let mut out = String::new();
    let when = |event: &str| {
        format!(
            r#"<p:stCondLst><p:cond evt="{event}" delay="0"><p:tn val="{id}"/></p:cond></p:stCondLst>"#
        )
    };
    // A sound plays once for everything that comes in together.
    if !matches!(step.start, Start::With) {
        if info.has(3) {
            let _ = write!(
                out,
                r#"<p:cmd type="evt" cmd="onstopaudio"><p:cBhvr><p:cTn display="0" masterRel="sameClick">{}</p:cTn><p:tgtEl><p:sldTgt/></p:tgtEl></p:cBhvr></p:cmd>"#,
                when("begin")
            );
        }
        if let Some((rel, name)) = &info.sound {
            let _ = write!(
                out,
                r#"<p:audio><p:cMediaNode><p:cTn display="0" masterRel="sameClick">{}<p:endCondLst><p:cond evt="onStopAudio" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:endCondLst></p:cTn><p:tgtEl><p:sndTgt r:embed="{rel}" name="{}"/></p:tgtEl></p:cMediaNode></p:audio>"#,
                when("begin"),
                escape(name)
            );
        }
    }
    let hide = |relation: &str, begin: &str| {
        format!(
            r#"<p:set><p:cBhvr><p:cTn dur="1" fill="hold" display="0" masterRel="{relation}" afterEffect="1">{begin}</p:cTn>{target}<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="hidden"/></p:to></p:set>"#
        )
    };
    match (info.after, info.dim) {
        (1, Some(color)) => {
            let _ = write!(
                out,
                r#"<p:animClr clrSpc="rgb" dir="cw"><p:cBhvr override="childStyle"><p:cTn dur="1" fill="hold" display="0" masterRel="nextClick" afterEffect="1"/>{target}<p:attrNameLst><p:attrName>ppt_c</p:attrName></p:attrNameLst></p:cBhvr><p:to>{}</p:to></p:animClr>"#,
                color.to_xml()
            );
        }
        (2, _) => out.push_str(&hide("nextClick", "")),
        (3, _) => out.push_str(&hide("sameClick", &when("end"))),
        _ => {}
    }
    if out.is_empty() {
        return out;
    }
    format!("<p:subTnLst>{out}</p:subTnLst>")
}
