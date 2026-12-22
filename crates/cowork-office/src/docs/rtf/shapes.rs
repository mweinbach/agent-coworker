//! Pictures, shapes, and text boxes.

use std::collections::HashMap;

use super::super::package::image_size;
use super::super::wml::{
    Anchor, Content, Drawing, Finished, Media, Place, Position, Shape, across, bitmap_file, down,
    placeable, preset,
};

pub const EMU_PER_TWIP: i64 = 635;
const EMU_PER_PIXEL: i64 = 9525;
const MAX_PICTURE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PROPERTIES: usize = 500;

/// A picture while its group is read.
#[derive(Debug, Clone, Default)]
pub struct NewPicture {
    bytes: Vec<u8>,
    /// The first of two digits.
    half: Option<u8>,
    is_metafile: bool,
    is_bitmap: bool,
    size: [i32; 2],
    goal: [i32; 2],
    scale: [i32; 2],
    /// Left, top, right, bottom.
    crop: [i32; 4],
    pub alt: String,
}

impl NewPicture {
    pub fn new() -> Self {
        Self {
            scale: [100, 100],
            ..Self::default()
        }
    }

    pub fn apply(&mut self, word: &str, value: Option<i32>) {
        let number = value.unwrap_or(0);
        match word {
            "wmetafile" => self.is_metafile = true,
            "dibitmap" => self.is_bitmap = true,
            "picw" => self.size[0] = number,
            "pich" => self.size[1] = number,
            "picwgoal" => self.goal[0] = number,
            "pichgoal" => self.goal[1] = number,
            "picscalex" => self.scale[0] = number,
            "picscaley" => self.scale[1] = number,
            "piccropl" => self.crop[0] = number,
            "piccropt" => self.crop[1] = number,
            "piccropr" => self.crop[2] = number,
            "piccropb" => self.crop[3] = number,
            _ => {}
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.bytes.len() + bytes.len() <= MAX_PICTURE_BYTES {
            self.bytes.extend_from_slice(bytes);
        }
    }

    pub fn push_digit(&mut self, digit: u8) {
        let Some(value) = char::from(digit).to_digit(16) else {
            return;
        };
        match self.half.take() {
            Some(half) => self.push(&[half * 16 + value as u8]),
            None => self.half = Some(value as u8),
        }
    }

    /// The picture as it stands in the text. `None` when it is of a kind that can't be shown.
    pub fn finish(self, media: &mut Media) -> Option<Drawing> {
        let bytes = if self.is_bitmap {
            bitmap_file(&self.bytes)?
        } else if self.is_metafile && !self.bytes.starts_with(&[0xd7, 0xcd, 0xc6, 0x9a]) {
            // The size is in hundredths of a millimeter.
            placeable(&self.bytes, [0, 0, self.size[0], self.size[1]], 2540)
        } else {
            self.bytes
        };
        if bytes.len() < 30 {
            return None;
        }
        let pixels = image_size(&bytes).map(|(w, h)| [w, h]);
        let index = media.add(bytes)?;
        let side = |at: usize| {
            let goal = i64::from(self.goal[at].max(0)) * EMU_PER_TWIP;
            let own = pixels.map_or(0, |p| i64::from(p[at]) * EMU_PER_PIXEL);
            let whole = [goal, own].into_iter().find(|v| *v > 0).unwrap_or(914_400);
            let cut = [self.crop[at], self.crop[at + 2]].map(|c| i64::from(c) * EMU_PER_TWIP);
            let left = (whole - cut[0] - cut[1]).max(1);
            let shown = left.saturating_mul(self.scale[at].clamp(1, 10_000).into()) / 100;
            // A cut that leaves nothing is a mistake in the file.
            let share = |cut: i64| (cut * 100_000 / whole).clamp(-100_000, 99_000) as i32;
            (shown, cut.map(share))
        };
        let ((width, across), (height, down)) = (side(0), side(1));
        let crop = [across[0], down[0], across[1], down[1]];
        let is_cut = crop[0] + crop[2] < 99_000 && crop[1] + crop[3] < 99_000;
        let content = Content::Picture {
            media: index,
            crop: if is_cut { crop } else { [0; 4] },
        };
        Some(Drawing {
            alt: self.alt,
            ..Drawing::new(width, height, content)
        })
    }
}

/// A shape while its group is read.
#[derive(Debug, Clone, Default)]
pub struct NewShape {
    /// Left, top, right, bottom.
    area: [i32; 4],
    from: [Option<&'static str>; 2],
    wrap: i32,
    side: i32,
    behind: bool,
    order: i32,
    locked: bool,
    properties: HashMap<String, String>,
    pub text: Option<Finished>,
    pub picture: Option<Drawing>,
    /// Older drawings give a size and not where they end.
    size: Option<[i32; 2]>,
    old_kind: Option<u16>,
    is_group: bool,
}

impl NewShape {
    /// Several shapes as one. The ones in it are shown, each on its own.
    pub fn group() -> Self {
        Self {
            is_group: true,
            ..Self::default()
        }
    }

    /// Finds where the shape is, if `outer` is the group that it is in. A group has a scale of
    /// its own for what is in it.
    pub fn place_in(&mut self, outer: &Self) {
        if !outer.is_group {
            return;
        }
        let scale = ["groupLeft", "groupTop", "groupRight", "groupBottom"].map(|n| outer.number(n));
        let own = ["relLeft", "relTop", "relRight", "relBottom"].map(|n| self.number(n));
        for at in 0..4 {
            let axis = at % 2;
            let (Some(from), Some(to), Some(own)) = (scale[axis], scale[axis + 2], own[at]) else {
                continue;
            };
            let [start, end] = [outer.area[axis], outer.area[axis + 2]].map(i128::from);
            let [from, to, own] = [from, to, own].map(i128::from);
            let place = start + (own - from) * (end - start) / (to - from).max(1);
            self.area[at] = place.clamp(i32::MIN.into(), i32::MAX.into()) as i32;
        }
        self.from = outer.from;
        (self.wrap, self.side, self.behind) = (outer.wrap, outer.side, outer.behind);
        self.order = self.order.max(outer.order);
    }
    pub fn apply(&mut self, word: &str, value: Option<i32>) {
        let number = value.unwrap_or(0);
        match word {
            "shpleft" | "dpx" => self.area[0] = number,
            "shptop" | "dpy" => self.area[1] = number,
            "shpright" => self.area[2] = number,
            "shpbottom" => self.area[3] = number,
            "dpxsize" => self.size.get_or_insert_default()[0] = number,
            "dpysize" => self.size.get_or_insert_default()[1] = number,
            "shpbxpage" | "dobxpage" => self.from[0] = Some("page"),
            "shpbxmargin" | "dobxmargin" => self.from[0] = Some("margin"),
            "shpbxcolumn" | "dobxcolumn" => self.from[0] = Some("column"),
            "shpbypage" | "dobypage" => self.from[1] = Some("page"),
            "shpbymargin" | "dobymargin" => self.from[1] = Some("margin"),
            "shpbypara" | "dobypara" => self.from[1] = Some("paragraph"),
            "shpwr" => self.wrap = number,
            "shpwrk" => self.side = number,
            "shpfblwtxt" => self.behind = number != 0,
            "shpz" | "dodhgt" => self.order = number,
            "shplockanchor" | "dolockanchor" => self.locked = true,
            "dprect" | "dptxbx" => self.old_kind = Some(1),
            "dpellipse" => self.old_kind = Some(3),
            "dpline" => self.old_kind = Some(20),
            _ => {}
        }
    }

    pub fn set(&mut self, name: &str, value: String) {
        if self.properties.len() < MAX_PROPERTIES {
            self.properties.insert(name.to_owned(), value);
        }
    }

    fn number(&self, name: &str) -> Option<i64> {
        self.properties.get(name)?.trim().parse().ok()
    }

    fn is_on(&self, name: &str, usual: bool) -> bool {
        self.number(name).map_or(usual, |v| v != 0)
    }

    fn color(&self, name: &str, usual: [u8; 3]) -> [u8; 3] {
        let value = self.number(name).and_then(|v| u32::try_from(v).ok());
        // Numbers past the colors stand for ones of the system.
        value.filter(|v| *v <= 0xff_ffff).map_or(usual, |v| {
            let [r, g, b, _] = v.to_le_bytes();
            [r, g, b]
        })
    }

    fn look(&self, text: Option<String>) -> Shape {
        let kind = self.number("shapeType").and_then(|k| u16::try_from(k).ok());
        let kind = kind.or(self.old_kind).unwrap_or(1);
        let is_line = matches!(kind, 20 | 32..=40);
        let inset = |name: &str, usual: i64| self.number(name).unwrap_or(usual);
        Shape {
            preset: preset(kind),
            fill: (self.is_on("fFilled", !is_line)).then(|| self.color("fillColor", [255; 3])),
            line: self.is_on("fLine", true).then(|| {
                let width = self.number("lineWidth").unwrap_or(9525);
                (self.color("lineColor", [0; 3]), width.clamp(0, 1_000_000))
            }),
            dash: match self.number("lineDashing") {
                Some(1) => Some("sysDash"),
                Some(2) => Some("sysDot"),
                Some(3) => Some("sysDashDot"),
                Some(4) => Some("sysDashDotDot"),
                Some(5) => Some("dot"),
                Some(6) => Some("dash"),
                Some(7) => Some("lgDash"),
                Some(8) => Some("dashDot"),
                Some(9) => Some("lgDashDot"),
                Some(10) => Some("lgDashDotDot"),
                _ => None,
            },
            text,
            insets: [
                inset("dyTextTop", 45_720),
                inset("dxTextLeft", 91_440),
                inset("dyTextBottom", 45_720),
                inset("dxTextRight", 91_440),
            ],
            align: match self.number("anchorText") {
                Some(1 | 4) => "ctr",
                Some(2 | 5) => "b",
                _ => "t",
            },
        }
    }

    /// The finished shape. `text` is that of its box.
    pub fn finish(mut self, text: Option<String>) -> Option<Drawing> {
        if let Some([width, height]) = self.size {
            self.area[2] = self.area[0].saturating_add(width);
            self.area[3] = self.area[1].saturating_add(height);
        }
        if self.is_group || self.is_on("fHidden", false) {
            return None;
        }
        let [left, top, right, bottom] = self.area.map(|v| i64::from(v) * EMU_PER_TWIP);
        let mut out = match self.picture.take() {
            Some(picture) => picture,
            // A frame for a picture that can't be shown.
            None if self.number("shapeType") == Some(75) => return None,
            None => Drawing::new(1, 1, Content::Shape(self.look(text))),
        };
        (out.width, out.height) = ((right - left).max(1), (bottom - top).max(1));
        // In 65,536ths of a degree.
        let angle = self
            .number("rotation")
            .unwrap_or(0)
            .clamp(-(360 << 16), 360 << 16);
        out.rotation = (angle * 60_000 / 65_536) as i32;
        out.flip = (self.is_on("fFlipH", false), self.is_on("fFlipV", false));
        if let Some(alt) = self.properties.get("wzDescription") {
            out.alt.clone_from(alt);
        }
        let code = |name: &str| self.number(name).and_then(|v| u32::try_from(v).ok());
        let from = |name: &str, usual: Option<&'static str>, names: [&'static str; 4]| {
            let own = code(name).and_then(|c| names.get(c as usize).copied());
            own.or(usual).unwrap_or(names[2])
        };
        let distance = |name: &str, usual: i64| self.number(name).unwrap_or(usual);
        out.anchor = Some(Anchor {
            horizontal: Place {
                from: from(
                    "posrelh",
                    self.from[0],
                    ["margin", "page", "column", "character"],
                ),
                position: across(code("posh")).map_or(Position::Offset(left), Position::Align),
            },
            vertical: Place {
                from: from(
                    "posrelv",
                    self.from[1],
                    ["margin", "page", "paragraph", "line"],
                ),
                position: down(code("posv")).map_or(Position::Offset(top), Position::Align),
            },
            wrap: match self.wrap {
                1 => "TopAndBottom",
                2 => "Square",
                4 => "Tight",
                5 => "Through",
                _ => "None",
            },
            side: match self.side {
                1 => "left",
                2 => "right",
                3 => "largest",
                _ => "bothSides",
            },
            behind: self.behind || self.is_on("fBehindDocument", false),
            distance: [
                distance("dyWrapDistTop", 0),
                distance("dxWrapDistLeft", 114_300),
                distance("dyWrapDistBottom", 0),
                distance("dxWrapDistRight", 114_300),
            ],
            order: self.order.max(0) as u32,
            locked: self.locked,
        });
        Some(out)
    }
}
