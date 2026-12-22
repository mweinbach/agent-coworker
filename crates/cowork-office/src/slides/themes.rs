//! The themes new decks can use, with their master and layouts.

use super::deck::Deck;
use super::edit::{THEME_TYPE, TREE_HEAD, XMLNS, part_with, to_emu};
use super::package::Package;
use super::theme::COLOR_SLOTS;
use super::xml::escape;

/// Slide size new decks are designed for, in points.
pub const WIDTH: f32 = 960.0;
pub const HEIGHT: f32 = 540.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Motif {
    /// A narrow strip down the left edge.
    Strip,
    /// A large circle running off the corner.
    Circle,
    /// A short line at the top of the page.
    Rule,
}

pub struct Design {
    pub name: &'static str,
    pub about: &'static str,
    /// In the order of [`COLOR_SLOTS`].
    colors: [&'static str; 12],
    heading: &'static str,
    body: &'static str,
    /// Light text on a dark page.
    dark: bool,
    /// Background and text of title, section, and closing slides.
    ground: &'static str,
    ink: &'static str,
    motif: Motif,
    motif_color: &'static str,
}

pub const DESIGNS: [Design; 6] = [
    Design {
        name: "clean",
        about: "white with navy title slides and a blue accent",
        colors: [
            "1B2430", "FFFFFF", "14304F", "F1F5F9", "2563EB", "0D9488", "D97706", "7C3AED",
            "DB2777", "64748B", "1D4ED8", "6D28D9",
        ],
        heading: "Arial",
        body: "Arial",
        dark: false,
        ground: "tx2",
        ink: "bg1",
        motif: Motif::Strip,
        motif_color: "accent1",
    },
    Design {
        name: "midnight",
        about: "dark navy pages with light text and bright accents",
        colors: [
            "0B1220", "F4F7FB", "17223A", "C9D4E5", "38BDF8", "A78BFA", "34D399", "FBBF24",
            "F472B6", "94A3B8", "7DD3FC", "C4B5FD",
        ],
        heading: "Arial",
        body: "Arial",
        dark: true,
        ground: "bg1",
        ink: "tx1",
        motif: Motif::Circle,
        motif_color: "bg2",
    },
    Design {
        name: "editorial",
        about: "warm paper white, serif headings, and earthy accents",
        colors: [
            "2B2622", "FFFDF8", "5B2A1E", "F3ECE0", "B4532A", "2F5D62", "B7862B", "7A4E6D",
            "6B7F3A", "8C8279", "9A3412", "7A4E6D",
        ],
        heading: "Georgia",
        body: "Arial",
        dark: false,
        ground: "bg2",
        ink: "tx1",
        motif: Motif::Rule,
        motif_color: "accent1",
    },
    Design {
        name: "forest",
        about: "white with deep green title slides and natural accents",
        colors: [
            "1E2A24", "FFFFFF", "1F4D3A", "EEF4EF", "2E7D5B", "7C9A3E", "C98A1B", "3B7EA1",
            "B65C3A", "6F7F76", "1F6F8B", "6B5B95",
        ],
        heading: "Trebuchet MS",
        body: "Trebuchet MS",
        dark: false,
        ground: "tx2",
        ink: "bg1",
        motif: Motif::Circle,
        motif_color: "accent1",
    },
    Design {
        name: "vivid",
        about: "white with violet title slides and strong, colorful accents",
        colors: [
            "18122B", "FFFFFF", "3B1E8F", "F4F1FF", "6D28D9", "DB2777", "EA580C", "0D9488",
            "2563EB", "71717A", "5B21B6", "BE185D",
        ],
        heading: "Arial",
        body: "Arial",
        dark: false,
        ground: "accent1",
        ink: "bg1",
        motif: Motif::Circle,
        motif_color: "tx2",
    },
    Design {
        name: "slate",
        about: "plain white and gray with one orange accent",
        colors: [
            "111827", "FFFFFF", "374151", "F3F4F6", "C2410C", "374151", "9CA3AF", "0F766E",
            "A16207", "4B5563", "C2410C", "4B5563",
        ],
        heading: "Arial",
        body: "Arial",
        dark: false,
        ground: "bg2",
        ink: "tx1",
        motif: Motif::Strip,
        motif_color: "accent1",
    },
];

/// A placeholder on a master or layout.
#[derive(Clone, Copy)]
struct Slot<'a> {
    name: &'a str,
    kind: &'a str,
    index: u32,
    /// Left, top, width, and height in points. `None` takes the master's place.
    at: Option<[f32; 4]>,
    anchor: &'a str,
    size: Option<f32>,
    bold: bool,
    color: Option<&'a str>,
    heading_font: bool,
    bullets: bool,
    prompt: &'a str,
}

const SLOT: Slot<'static> = Slot {
    name: "Text",
    kind: "body",
    index: 1,
    at: None,
    anchor: "",
    size: None,
    bold: false,
    color: None,
    heading_font: false,
    bullets: false,
    prompt: "Click to add text",
};

fn color_xml(color: &str) -> String {
    // "tx1/70" is 70 percent of the text color, for quieter text.
    match color.split_once('/') {
        Some((name, share)) => format!(
            r#"<a:solidFill><a:schemeClr val="{name}"><a:alpha val="{share}000"/></a:schemeClr></a:solidFill>"#
        ),
        None => format!(r#"<a:solidFill><a:schemeClr val="{color}"/></a:solidFill>"#),
    }
}

impl Slot<'_> {
    fn to_xml(self, id: u32) -> String {
        let place = self
            .at
            .map(|[x, y, w, h]| {
                format!(
                    r#"<a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm>"#,
                    to_emu(x),
                    to_emu(y),
                    to_emu(w),
                    to_emu(h)
                )
            })
            .unwrap_or_default();
        let index = if self.index > 0 {
            format!(r#" idx="{}""#, self.index)
        } else {
            String::new()
        };
        let kind = if self.kind == "obj" {
            String::new()
        } else {
            format!(r#" type="{}""#, self.kind)
        };
        let anchor = if self.anchor.is_empty() {
            String::new()
        } else {
            format!(r#" anchor="{}""#, self.anchor)
        };
        let mut run = String::new();
        if let Some(size) = self.size {
            run.push_str(&format!(r#" sz="{:.0}""#, size * 100.0));
        }
        if self.bold {
            run.push_str(r#" b="1""#);
        }
        let mut inner = String::new();
        inner.push_str(&self.color.map(color_xml).unwrap_or_default());
        if self.heading_font {
            inner.push_str(r#"<a:latin typeface="+mj-lt"/>"#);
        }
        let levels = if matches!(self.kind, "body" | "subTitle") && !self.bullets {
            (1..=5)
                .map(|n| {
                    format!(
                        r#"<a:lvl{n}pPr marL="0" indent="0"><a:buNone/><a:defRPr{run}>{inner}</a:defRPr></a:lvl{n}pPr>"#
                    )
                })
                .collect()
        } else if run.is_empty() && inner.is_empty() {
            String::new()
        } else {
            format!(r#"<a:lvl1pPr><a:defRPr{run}>{inner}</a:defRPr></a:lvl1pPr>"#)
        };
        let body = match self.kind {
            "sldNum" => r#"<a:p><a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>‹#›</a:t></a:fld></a:p>"#.to_owned(),
            "dt" | "ftr" => r#"<a:p><a:endParaRPr lang="en-US"/></a:p>"#.to_owned(),
            _ => format!(
                r#"<a:p><a:r><a:rPr lang="en-US"/><a:t>{}</a:t></a:r></a:p>"#,
                escape(self.prompt)
            ),
        };
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph{kind}{index}/></p:nvPr></p:nvSpPr><p:spPr>{place}</p:spPr><p:txBody><a:bodyPr{anchor}><a:normAutofit/></a:bodyPr><a:lstStyle>{levels}</a:lstStyle>{body}</p:txBody></p:sp>"#,
            escape(self.name)
        )
    }
}

/// A plain shape that belongs to the design.
fn ornament(id: u32, kind: &str, [x, y, w, h]: [f32; 4], color: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Ornament {id}"/><p:cNvSpPr/><p:nvPr userDrawn="1"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="{kind}"><a:avLst/></a:prstGeom>{}<a:ln><a:noFill/></a:ln></p:spPr></p:sp>"#,
        to_emu(x),
        to_emu(y),
        to_emu(w),
        to_emu(h),
        color_xml(color)
    )
}

struct Layout<'a> {
    name: &'static str,
    /// The role PowerPoint knows, when there is one.
    kind: Option<&'static str>,
    /// Uses the title slide's background.
    ground: bool,
    footers: bool,
    slots: Vec<Slot<'a>>,
    extra: String,
}

fn layouts(design: &Design) -> Vec<Layout<'_>> {
    let left = 54.0;
    let (top, tall) = (118.0, 364.0);
    let half = 414.0;
    let right = WIDTH - left - half;
    let title = Slot {
        name: "Title",
        kind: "title",
        index: 0,
        prompt: "Click to add title",
        ..SLOT
    };
    let content = |index, at| Slot {
        name: "Content",
        kind: "obj",
        index,
        at: Some(at),
        ..SLOT
    };
    let heading = |index, at| Slot {
        name: "Heading",
        index,
        at: Some(at),
        anchor: "b",
        size: Some(18.0),
        bold: true,
        color: Some("accent1"),
        prompt: "Heading",
        ..SLOT
    };
    let quiet: &str = if design.ink == "bg1" {
        "bg1/85"
    } else {
        "tx1/75"
    };
    let opening = |at: [f32; 4], size: f32| Slot {
        at: Some(at),
        anchor: "b",
        size: Some(size),
        color: Some(design.ink),
        ..title
    };
    let motif = || match design.motif {
        Motif::Strip => ornament(90, "rect", [0.0, 0.0, 20.0, HEIGHT], design.motif_color),
        // The circle stays inside the page so that nothing sticks out of a picture of the slide.
        Motif::Circle => ornament(
            90,
            "ellipse",
            [WIDTH - 330.0, HEIGHT - 300.0, 420.0, 420.0],
            &format!("{}/55", design.motif_color),
        ),
        Motif::Rule => ornament(90, "rect", [79.0, 72.0, 96.0, 6.0], design.motif_color),
    };
    let plain = |name, kind, slots| Layout {
        name,
        kind: Some(kind),
        ground: false,
        footers: true,
        slots,
        extra: String::new(),
    };
    let custom = |name, slots| Layout {
        kind: None,
        ..plain(name, "", slots)
    };
    let three = |i: f32| left + i * (268.0 + 24.0);
    vec![
        Layout {
            ground: true,
            footers: false,
            extra: motif(),
            ..plain(
                "Title Slide",
                "title",
                vec![
                    Slot {
                        kind: "ctrTitle",
                        ..opening([72.0, 150.0, 720.0, 150.0], 44.0)
                    },
                    Slot {
                        name: "Subtitle",
                        kind: "subTitle",
                        at: Some([72.0, 312.0, 720.0, 80.0]),
                        size: Some(20.0),
                        color: Some(quiet),
                        prompt: "Click to add subtitle",
                        ..SLOT
                    },
                ],
            )
        },
        plain(
            "Title and Content",
            "obj",
            vec![title, content(1, [left, top, WIDTH - left * 2.0, tall])],
        ),
        Layout {
            ground: true,
            extra: motif(),
            footers: false,
            ..plain(
                "Section Header",
                "secHead",
                vec![
                    opening([72.0, 170.0, 760.0, 130.0], 38.0),
                    Slot {
                        at: Some([72.0, 312.0, 700.0, 90.0]),
                        size: Some(18.0),
                        color: Some(quiet),
                        ..SLOT
                    },
                ],
            )
        },
        plain(
            "Two Content",
            "twoObj",
            vec![
                title,
                content(1, [left, top, half, tall]),
                content(2, [right, top, half, tall]),
            ],
        ),
        plain(
            "Comparison",
            "twoTxTwoObj",
            vec![
                title,
                heading(1, [left, top, half, 32.0]),
                content(2, [left, top + 38.0, half, tall - 38.0]),
                heading(3, [right, top, half, 32.0]),
                content(4, [right, top + 38.0, half, tall - 38.0]),
            ],
        ),
        custom(
            "Three Columns",
            std::iter::once(title)
                .chain((0..3u8).flat_map(|i| {
                    let x = three(f32::from(i));
                    let index = 10 + u32::from(i) * 2;
                    [
                        heading(index, [x, top, 268.0, 32.0]),
                        Slot {
                            size: Some(16.0),
                            ..content(index + 1, [x, top + 38.0, 268.0, tall - 38.0])
                        },
                    ]
                }))
                .collect(),
        ),
        plain("Title Only", "titleOnly", vec![title]),
        Layout {
            footers: false,
            ..plain(
                "Picture with Caption",
                "picTx",
                vec![
                    Slot {
                        at: Some([left, 96.0, 400.0, 120.0]),
                        ..title
                    },
                    Slot {
                        name: "Picture",
                        kind: "pic",
                        index: 13,
                        at: Some([500.0, 0.0, 460.0, HEIGHT]),
                        prompt: "Click to add a picture",
                        ..SLOT
                    },
                    Slot {
                        at: Some([left, 228.0, 400.0, 250.0]),
                        size: Some(18.0),
                        bullets: true,
                        ..SLOT
                    },
                ],
            )
        },
        custom(
            "Content with Notes",
            vec![
                title,
                content(1, [left, top, 572.0, tall]),
                Slot {
                    index: 2,
                    at: Some([650.0, top, 256.0, tall]),
                    size: Some(16.0),
                    anchor: "ctr",
                    ..SLOT
                },
            ],
        ),
        custom(
            "Big Number",
            vec![
                title,
                Slot {
                    name: "Number",
                    index: 10,
                    at: Some([left, 140.0, WIDTH - left * 2.0, 170.0]),
                    anchor: "b",
                    size: Some(120.0),
                    bold: true,
                    color: Some("accent1"),
                    heading_font: true,
                    prompt: "00%",
                    ..SLOT
                },
                Slot {
                    index: 11,
                    at: Some([left, 318.0, 700.0, 130.0]),
                    size: Some(22.0),
                    prompt: "What the number means",
                    ..SLOT
                },
            ],
        ),
        Layout {
            extra: quote_mark(),
            ..custom(
                "Quote",
                vec![
                    Slot {
                        name: "Quote",
                        index: 10,
                        at: Some([120.0, 130.0, 720.0, 220.0]),
                        anchor: "b",
                        size: Some(32.0),
                        heading_font: true,
                        prompt: "Quote",
                        ..SLOT
                    },
                    Slot {
                        name: "Source",
                        index: 11,
                        at: Some([120.0, 362.0, 720.0, 50.0]),
                        size: Some(16.0),
                        bold: true,
                        color: Some("accent1"),
                        prompt: "Name, role",
                        ..SLOT
                    },
                ],
            )
        },
        Layout {
            ground: true,
            footers: false,
            extra: motif(),
            ..custom(
                "Closing",
                vec![
                    opening([72.0, 170.0, 760.0, 130.0], 44.0),
                    Slot {
                        at: Some([72.0, 312.0, 700.0, 110.0]),
                        size: Some(18.0),
                        color: Some(quiet),
                        ..SLOT
                    },
                ],
            )
        },
        plain("Blank", "blank", Vec::new()),
    ]
}

fn quote_mark() -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="90" name="Quote mark"/><p:cNvSpPr txBox="1"/><p:nvPr userDrawn="1"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square" lIns="0" tIns="0" rIns="0" bIns="0"/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="14000">{}<a:latin typeface="Georgia"/></a:rPr><a:t>“</a:t></a:r></a:p></p:txBody></p:sp>"#,
        to_emu(50.0),
        to_emu(196.0),
        to_emu(70.0),
        to_emu(120.0),
        color_xml("accent1")
    )
}

/// A theme part with flat fills and no effects. The names must be escaped already.
pub(super) fn theme_xml(name: &str, colors: &[&str; 12], heading: &str, text: &str) -> String {
    let colors: String = COLOR_SLOTS
        .iter()
        .zip(colors)
        .map(|(slot, hex)| format!(r#"<a:{slot}><a:srgbClr val="{hex}"/></a:{slot}>"#))
        .collect();
    let font = |tag: &str, name: &str| {
        format!(
            r#"<a:{tag}><a:latin typeface="{name}"/><a:ea typeface=""/><a:cs typeface=""/></a:{tag}>"#
        )
    };
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
    let line = |width: u32| {
        format!(
            r#"<a:ln w="{width}" cap="flat" cmpd="sng" algn="ctr">{fill}<a:prstDash val="solid"/></a:ln>"#
        )
    };
    format!(
        r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="{name}"><a:themeElements><a:clrScheme name="{name}">{colors}</a:clrScheme><a:fontScheme name="{name}">{}{}</a:fontScheme><a:fmtScheme name="{name}"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{}{}{}</a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>"#,
        font("majorFont", heading),
        font("minorFont", text),
        line(6_350),
        line(12_700),
        line(19_050),
    )
}

/// Levels for text outside placeholders.
fn plain_levels() -> String {
    (1..=9)
        .map(|n| {
            format!(
                r#"<a:lvl{n}pPr marL="{}" algn="l" defTabSz="914400" rtl="0" eaLnBrk="1" latinLnBrk="0" hangingPunct="1">{}</a:lvl{n}pPr>"#,
                (n - 1) * 457_200,
                run_style(18.0, "mn", false)
            )
        })
        .collect()
}

fn run_style(size: f32, font: &str, bold: bool) -> String {
    format!(
        r#"<a:defRPr sz="{:.0}" b="{}" kern="1200"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+{font}-lt"/><a:ea typeface="+{font}-ea"/><a:cs typeface="+{font}-cs"/></a:defRPr>"#,
        size * 100.0,
        u8::from(bold)
    )
}

fn text_styles() -> String {
    let body: String = [20.0, 18.0, 16.0, 14.0, 14.0, 14.0, 14.0, 14.0, 14.0]
        .iter()
        .enumerate()
        .map(|(i, size)| {
            let n = i + 1;
            let margin = to_emu(18.0 + 20.0 * i as f32);
            let before = if i == 0 { 1000 } else { 500 };
            format!(
                r#"<a:lvl{n}pPr marL="{margin}" indent="-228600" algn="l" defTabSz="914400" rtl="0" eaLnBrk="1" latinLnBrk="0" hangingPunct="1"><a:lnSpc><a:spcPct val="100000"/></a:lnSpc><a:spcBef><a:spcPts val="{before}"/></a:spcBef><a:buClr><a:schemeClr val="accent1"/></a:buClr><a:buFont typeface="Arial"/><a:buChar char="•"/>{}</a:lvl{n}pPr>"#,
                run_style(*size, "mn", false)
            )
        })
        .collect();
    format!(
        r#"<p:txStyles><p:titleStyle><a:lvl1pPr algn="l" defTabSz="914400" rtl="0" eaLnBrk="1" latinLnBrk="0" hangingPunct="1"><a:lnSpc><a:spcPct val="95000"/></a:lnSpc><a:spcBef><a:spcPct val="0"/></a:spcBef><a:buNone/>{}</a:lvl1pPr></p:titleStyle><p:bodyStyle>{body}</p:bodyStyle><p:otherStyle>{}</p:otherStyle></p:txStyles>"#,
        run_style(30.0, "mj", true),
        plain_levels()
    )
}

const OFFICE: &str = "application/vnd.openxmlformats-officedocument.presentationml";

/// An empty deck in this design.
pub fn blank(design: &Design, title: &str) -> Result<Deck, String> {
    let mut package = Package::empty()?;
    part_with(
        &mut package,
        "ppt/theme/theme1.xml",
        THEME_TYPE,
        &theme_xml(design.name, &design.colors, design.heading, design.body),
    )?;

    let small = |name, kind, index, at| {
        Slot {
            name,
            kind,
            index,
            at: Some(at),
            anchor: "ctr",
            size: Some(10.0),
            color: Some("tx1/65"),
            ..SLOT
        }
        .to_xml(index + 2)
    };
    let mut master = String::new();
    master.push_str(
        &Slot {
            name: "Title",
            kind: "title",
            index: 0,
            at: Some([54.0, 30.0, 852.0, 72.0]),
            anchor: "b",
            prompt: "Click to edit the title style",
            ..SLOT
        }
        .to_xml(2),
    );
    master.push_str(
        &Slot {
            name: "Text",
            at: Some([54.0, 118.0, 852.0, 364.0]),
            bullets: true,
            prompt: "Click to edit the text styles",
            ..SLOT
        }
        .to_xml(3),
    );
    master.push_str(&small("Date", "dt", 2, [560.0, 500.0, 200.0, 24.0]));
    master.push_str(&small("Footer", "ftr", 3, [54.0, 500.0, 480.0, 24.0]));
    // Numbers line up with the right edge of the content.
    master.push_str(
        &small("Slide Number", "sldNum", 4, [806.0, 500.0, 100.0, 24.0])
            .replace(r#"<a:lvl1pPr>"#, r#"<a:lvl1pPr algn="r">"#),
    );
    let map = if design.dark {
        r#"bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2""#
    } else {
        r#"bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2""#
    };
    let list = layouts(design);
    let ids: String = (0..list.len())
        .map(|i| {
            format!(
                r#"<p:sldLayoutId id="{}" r:id="rId{}"/>"#,
                2_147_483_649u32 + i as u32,
                i + 1
            )
        })
        .collect();
    let source = format!(
        r#"<p:sldMaster {XMLNS}><p:cSld><p:bg><p:bgPr><a:solidFill><a:schemeClr val="bg1"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree>{TREE_HEAD}{master}</p:spTree></p:cSld><p:clrMap {map} accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst>{ids}</p:sldLayoutIdLst>{}</p:sldMaster>"#,
        text_styles()
    );
    let master = "ppt/slideMasters/slideMaster1.xml";
    part_with(
        &mut package,
        master,
        &format!("{OFFICE}.slideMaster+xml"),
        &source,
    )?;
    for (i, layout) in list.iter().enumerate() {
        let part = format!("ppt/slideLayouts/slideLayout{}.xml", i + 1);
        let mut shapes = layout.extra.clone();
        for (n, slot) in layout.slots.iter().enumerate() {
            shapes.push_str(&slot.to_xml(n as u32 + 2));
        }
        if layout.footers {
            for (n, (name, kind, index)) in [
                ("Date", "dt", 20),
                ("Footer", "ftr", 21),
                ("Slide Number", "sldNum", 22),
            ]
            .into_iter()
            .enumerate()
            {
                shapes.push_str(
                    &Slot {
                        name,
                        kind,
                        index,
                        ..SLOT
                    }
                    .to_xml(n as u32 + 30),
                );
            }
        }
        let background = if layout.ground {
            format!(
                r#"<p:bg><p:bgPr>{}<a:effectLst/></p:bgPr></p:bg>"#,
                color_xml(design.ground)
            )
        } else {
            String::new()
        };
        let kind = match layout.kind {
            Some(kind) => format!(r#" type="{kind}" preserve="1""#),
            None => r#" preserve="1" userDrawn="1""#.to_owned(),
        };
        let source = format!(
            r#"<p:sldLayout {XMLNS}{kind}><p:cSld name="{}">{background}<p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#,
            layout.name
        );
        part_with(
            &mut package,
            &part,
            &format!("{OFFICE}.slideLayout+xml"),
            &source,
        )?;
        package.relate(&part, "slideMaster", master)?;
        package.relate(master, "slideLayout", &part)?;
    }
    package.relate(master, "theme", "ppt/theme/theme1.xml")?;

    let main = "ppt/presentation.xml";
    part_with(
        &mut package,
        main,
        &format!("{OFFICE}.presentation.main+xml"),
        &format!(
            r#"<p:presentation {XMLNS} saveSubsetFonts="1"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst/><p:sldSz cx="{}" cy="{}"/><p:notesSz cx="6858000" cy="9144000"/><p:defaultTextStyle>{}</p:defaultTextStyle></p:presentation>"#,
            to_emu(WIDTH),
            to_emu(HEIGHT),
            plain_levels()
        ),
    )?;
    package.relate(main, "slideMaster", master)?;
    package.relate(main, "theme", "ppt/theme/theme1.xml")?;
    package.relate("", "officeDocument", main)?;

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    part_with(
        &mut package,
        "docProps/core.xml",
        "application/vnd.openxmlformats-package.core-properties+xml",
        &format!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{}</dc:title><dcterms:created xsi:type="dcterms:W3CDTF">{now}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{now}</dcterms:modified></cp:coreProperties>"#,
            escape(title)
        ),
    )?;
    package.relate(
        "",
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
        "docProps/core.xml",
    )?;
    Deck::of(package)
}
