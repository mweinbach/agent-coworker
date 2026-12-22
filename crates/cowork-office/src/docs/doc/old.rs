//! Files of Word 6 and Word 95. Their property changes have one-byte codes and some shorter values;
//! here they become those of Word 97, which everything else reads.

use super::super::wml::{ListLevel, Paint, number_format};
use super::bytes::{part, u8_at, u16_at};
use super::looks::Fonts;

/// Code in the newer form for the numbering that these versions keep in each paragraph.
pub const NUMBERING: u16 = 0xc63e;
pub const NUMBERING_LEVEL: u16 = 0x25ff;

/// How long a value is.
enum Size {
    Fixed(usize),
    /// Its size comes first, in one byte.
    Short,
    /// Its size comes first, in two bytes, and counts one of them.
    Long,
}

fn size(code: u8) -> Size {
    match code {
        0 | 52 | 83 | 163 => Size::Fixed(0),
        2 | 16..=19 | 21 | 22 | 26..=28 | 30..=36 | 38..=43 | 45..=49 => Size::Fixed(2),
        69 | 72 | 80 | 93 | 96 | 97 | 99 | 101 | 107 | 109 | 110 | 121..=124 => Size::Fixed(2),
        140 | 141 | 144 | 145 | 148 | 149 | 154..=157 | 160 | 161 | 164..=171 => Size::Fixed(2),
        182..=184 | 189 | 195 | 197 | 198 => Size::Fixed(2),
        73 | 95 | 136 | 137 => Size::Fixed(3),
        20 | 70 | 192 | 194 | 196 | 200 => Size::Fixed(4),
        193 | 199 => Size::Fixed(5),
        187 => Size::Fixed(12),
        3
        | 12
        | 15
        | 23
        | 64
        | 68
        | 74
        | 77
        | 79
        | 81
        | 82
        | 103
        | 105
        | 106
        | 108
        | 111..=116
        | 120
        | 133
        | 179
        | 181
        | 191
        | 207 => Size::Short,
        188 | 190 => Size::Long,
        _ => Size::Fixed(1),
    }
}

/// The code of Word 97 for a change whose value is the same there.
fn same(code: u8) -> Option<u16> {
    Some(match code {
        2 => 0x4600,
        4 => 0x2602,
        5 => 0x2403,
        7 => 0x2405,
        8 => 0x2406,
        9 => 0x2407,
        13 => NUMBERING_LEVEL,
        14 => 0x240c,
        16 => 0x840e,
        17 => 0x840f,
        18 => 0x4610,
        19 => 0x8411,
        20 => 0x6412,
        21 => 0xa413,
        22 => 0xa414,
        24 => 0x2416,
        25 => 0x2417,
        26 => 0x8418,
        27 => 0x8419,
        28 => 0x841a,
        29 => 0x261b,
        37 => 0x2423,
        44 => 0x242a,
        45 => 0x442b,
        46 => 0x442c,
        47 => 0x442d,
        48 => 0x842e,
        49 => 0x842f,
        51 => 0x2431,
        65 => 0x0800,
        66 => 0x0801,
        67 => 0x0802,
        69 => 0x4804,
        70 => 0x6805,
        71 => 0x0806,
        75 => 0x080a,
        80 => 0x4a30,
        85 => 0x0835,
        86 => 0x0836,
        87 => 0x0837,
        88 => 0x0838,
        89 => 0x0839,
        90 => 0x083a,
        91 => 0x083b,
        92 => 0x083c,
        93 => 0x4a3d,
        94 => 0x2a3e,
        96 => 0x8840,
        97 => 0x486d,
        98 => 0x2a42,
        99 => 0x4a43,
        101 => 0x4845,
        104 => 0x2a48,
        107 => 0x484b,
        117 => 0x0855,
        118 => 0x0856,
        136 => 0xf203,
        137 => 0xf204,
        138 => 0x3005,
        142 => 0x3009,
        143 => 0x300a,
        144 => 0x500b,
        145 => 0x900c,
        147 => 0x300e,
        150 => 0x3011,
        152 => 0x3013,
        153 => 0x3014,
        154 => 0x5015,
        155 => 0x9016,
        156 => 0xb017,
        157 => 0xb018,
        158 => 0x3019,
        159 => 0x301a,
        160 => 0x501b,
        161 => 0x501c,
        162 => 0x301d,
        164 => 0xb01f,
        165 => 0xb020,
        166 => 0xb021,
        167 => 0xb022,
        168 => 0x9023,
        169 => 0x9024,
        170 => 0xb025,
        182 => 0x5400,
        183 => 0x9601,
        184 => 0x9602,
        185 => 0x3403,
        186 => 0x3404,
        189 => 0x9407,
        194 => 0x7621,
        195 => 0x5622,
        196 => 0x7623,
        197 => 0x5624,
        198 => 0x5625,
        _ => return None,
    })
}

/// A border of two bytes as one of four.
fn border(value: &[u8]) -> [u8; 4] {
    let word = u16_at(value, 0).unwrap_or(0);
    let width = (word & 7) as u8;
    let kind = match (word >> 3 & 3, width) {
        (0, _) => 0,
        // These widths stand for kinds of line.
        (_, 6) => 6,
        (_, 7) => 7,
        (3, _) => 3,
        _ => 1,
    };
    let shadow = (word >> 5 & 1) as u8;
    let color = (word >> 6 & 0x1f) as u8;
    let space = (word >> 11 & 0x1f) as u8;
    // Widths count in three quarters of a point.
    let size = if width >= 6 { 6 } else { width.max(1) * 6 };
    [size, kind, color, space | shadow << 5]
}

/// The changes in the form of Word 97. Ones that have no meaning there are left out.
pub fn translate(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut at = 0;
    while let Some(code) = u8_at(data, at) {
        at += 1;
        let (skip, size) = match size(code) {
            Size::Fixed(size) => (0, size),
            Size::Short => match (code, u8_at(data, at)) {
                (23, Some(255)) => {
                    let removed = usize::from(u8_at(data, at + 1).unwrap_or(0));
                    let added = u8_at(data, at + 2 + removed * 4).unwrap_or(0);
                    (1, 2 + removed * 4 + usize::from(added) * 3)
                }
                (_, size) => (1, size.unwrap_or(0).into()),
            },
            Size::Long => {
                let size = usize::from(u16_at(data, at).unwrap_or(1));
                (2, size.saturating_sub(1))
            }
        };
        let value = part(data, at + skip, size);
        if value.len() < size {
            break;
        }
        at += skip + size;
        one(code, value, &mut out);
    }
    out
}

fn one(code: u8, value: &[u8], out: &mut Vec<u8>) {
    let mut put = |code: u16, value: &[u8]| {
        out.extend(code.to_le_bytes());
        out.extend(value);
    };
    // Values whose size comes first are never longer than a byte can say.
    let sized = |value: &[u8]| {
        let mut out = vec![value.len().min(255) as u8];
        out.extend(value);
        out
    };
    if let Some(code) = same(code) {
        put(code, value);
        return;
    }
    match code {
        12 => put(NUMBERING, &sized(value)),
        15 => put(0xc60d, &sized(value)),
        23 => {
            let mut whole = sized(value);
            // Too long for its size; the newer form counts it the same way.
            if value.len() > 254 {
                whole[0] = 255;
            }
            put(0xc615, &whole);
        }
        38..=42 => put(0x6424 + u16::from(code - 38), &border(value)),
        68 => put(0x6a03, &[part(value, 0, 4), &[0; 4]].concat()[..4]),
        74 => {
            if let (Some(font), Some(code)) = (u16_at(value, 0), u8_at(value, 2)) {
                let mut whole = font.to_le_bytes().to_vec();
                whole.extend((0xf000 | u16::from(code)).to_le_bytes());
                put(0x6a09, &whole);
            }
        }
        83 => put(0x2a33, &[0]),
        95 if u8_at(value, 0) > Some(0) => put(0x4a43, &[value[0], 0]),
        187 => {
            let borders = value.as_chunks::<2>().0.iter();
            let whole: Vec<u8> = borders.flat_map(|b| border(b)).collect();
            put(0xd605, &sized(&whole));
        }
        190 => put(0xd608, &table(value)),
        191 => put(0xd609, &sized(value)),
        193 => {
            let mut whole = part(value, 0, 3).to_vec();
            whole.extend(border(part(value, 3, 2)));
            put(0xd620, &sized(&whole));
        }
        200 => {
            let shade = super::looks::short_shade(u16_at(value, 2).unwrap_or(0));
            let mut whole = part(value, 0, 2).to_vec();
            whole.extend(color(shade.front));
            whole.extend(color(shade.back));
            whole.extend((u16_at(value, 2).unwrap_or(0) >> 10).to_le_bytes());
            put(0xd62d, &sized(&whole));
        }
        _ => {}
    }
}

fn color(paint: Paint) -> [u8; 4] {
    match paint {
        Paint::Auto => [0, 0, 0, 0xff],
        Paint::Rgb([r, g, b]) => [r, g, b, 0],
    }
}

/// The cells of a row, whose merging and borders are said in fewer bytes.
fn table(value: &[u8]) -> Vec<u8> {
    let count = usize::from(u8_at(value, 0).unwrap_or(0)).min(64);
    let head = 1 + (count + 1) * 2;
    let mut out = part(value, 0, head).to_vec();
    out.resize(head, 0);
    for index in 0..count {
        let cell = part(value, head + index * 10, 10);
        let flags = u16_at(cell, 0).unwrap_or(0);
        let merged: u16 = match flags & 3 {
            1 | 3 => 2,
            2 => 1,
            _ => 0,
        };
        out.extend(merged.to_le_bytes());
        out.extend([0, 0]);
        for side in 0..4 {
            out.extend(border(part(cell, 2 + side * 2, 2)));
        }
    }
    let mut whole = ((out.len() + 1) as u16).to_le_bytes().to_vec();
    whole.extend(out);
    whole
}

/// The numbering kept in a paragraph as a level of a list. `kind` says whether it is a bullet.
pub fn numbering(value: &[u8], kind: u8, fonts: &Fonts, page: u16) -> ListLevel {
    let byte = |at| u8_at(value, at).unwrap_or(0);
    let word = |at| u16_at(value, at).unwrap_or(0);
    let wide = value.len() > 60;
    // Word 97 writes the same thing with 16-bit characters.
    let text = |from: usize, count: usize| {
        if wide {
            super::bytes::wide_text(value, 20 + from * 2, count)
        } else {
            super::super::codepage::decode(part(value, 20 + from, count), page).into_owned()
        }
    };
    let (before, after) = (usize::from(byte(1)).min(32), usize::from(byte(2)).min(32));
    let bullet = kind == 11;
    let mut level = ListLevel {
        start: word(10).into(),
        format: if bullet {
            "bullet"
        } else {
            number_format(byte(0))
        },
        text: if bullet {
            text(0, before.max(1))
        } else {
            let level = if (1..=9).contains(&kind) { kind } else { 1 };
            format!("{}%{level}{}", text(0, before), text(before, after))
        },
        align: match byte(3) & 3 {
            1 => "center",
            2 => "right",
            _ => "left",
        },
        ..ListLevel::default()
    };
    level.chars.fonts = fonts
        .name(word(6))
        .filter(|_| word(6) != 0 || bullet)
        .map(|name| super::super::wml::Fonts::all(&name))
        .unwrap_or_default();
    level.chars.size = (word(8) > 0).then(|| word(8));
    let indent = i32::from(word(12).cast_signed()).max(0);
    if byte(3) & 8 != 0 && indent > 0 {
        level.para.left = Some(indent);
        level.para.first = Some(-indent);
    }
    level
}
