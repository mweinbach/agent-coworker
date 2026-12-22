//! Symbol fonts such as Symbol and Wingdings, whose letters stand for pictures. Files store the
//! letter or a private code from U+F000, so without the font the text needs real characters.

/// Characters for codes 0x20 to 0x7E of the Symbol font.
const SYMBOL_LOW: &str = " !∀#∃%&∋()∗+,−./0123456789:;<=>?≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_‾αβχδεφγηιϕκλμνοπθρστυϖωξψζ{|}∼";
/// Characters for codes 0xA0 to 0xFE of the Symbol font.
const SYMBOL_HIGH: &str = "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓°±″≥×∝∂•÷≠≡≈…⏐⎯↵ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓◊⟨®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪\u{f8ff}⟩∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭";

const WINGDINGS: &[(u8, char)] = &[
    (0x20, ' '),
    (0x22, '✂'),
    (0x28, '☎'),
    (0x2a, '✉'),
    (0x36, '⌛'),
    (0x3e, '✇'),
    (0x3f, '✍'),
    (0x41, '✌'),
    (0x45, '☜'),
    (0x46, '☞'),
    (0x47, '☝'),
    (0x48, '☟'),
    (0x4a, '☺'),
    (0x4c, '☹'),
    (0x51, '✈'),
    (0x52, '☼'),
    (0x54, '❄'),
    (0x5a, '☪'),
    (0x5b, '☯'),
    (0x6c, '●'),
    (0x6d, '❍'),
    (0x6e, '■'),
    (0x6f, '□'),
    (0x71, '❑'),
    (0x72, '❒'),
    (0x73, '⬧'),
    (0x74, '⧫'),
    (0x75, '◆'),
    (0x76, '❖'),
    (0x77, '⬥'),
    (0x78, '⌧'),
    (0x7b, '❀'),
    (0x7c, '✿'),
    (0x7d, '❝'),
    (0x7e, '❞'),
    (0x80, '⓪'),
    (0x81, '①'),
    (0x82, '②'),
    (0x83, '③'),
    (0x84, '④'),
    (0x85, '⑤'),
    (0x86, '⑥'),
    (0x87, '⑦'),
    (0x88, '⑧'),
    (0x89, '⑨'),
    (0x8a, '⑩'),
    (0x8b, '⓿'),
    (0x8c, '❶'),
    (0x8d, '❷'),
    (0x8e, '❸'),
    (0x8f, '❹'),
    (0x90, '❺'),
    (0x91, '❻'),
    (0x92, '❼'),
    (0x93, '❽'),
    (0x94, '❾'),
    (0x95, '❿'),
    (0x9e, '·'),
    (0x9f, '•'),
    (0xa1, '○'),
    (0xa4, '◉'),
    (0xa7, '▪'),
    (0xa8, '◻'),
    (0xaa, '✦'),
    (0xab, '★'),
    (0xac, '✶'),
    (0xad, '✴'),
    (0xae, '✹'),
    (0xb0, '⌖'),
    (0xb5, '✪'),
    (0xb6, '✰'),
    (0xd5, '⌫'),
    (0xd6, '⌦'),
    (0xd8, '➢'),
    (0xdc, '➲'),
    (0xdf, '←'),
    (0xe0, '→'),
    (0xe1, '↑'),
    (0xe2, '↓'),
    (0xe8, '➔'),
    (0xef, '⇦'),
    (0xf0, '⇨'),
    (0xf1, '⇧'),
    (0xf2, '⇩'),
    (0xf3, '⬄'),
    (0xf4, '⇳'),
    (0xfb, '✗'),
    (0xfc, '✔'),
    (0xfd, '☒'),
    (0xfe, '☑'),
];

const WINGDINGS_2: &[(u8, char)] = &[
    (0x20, ' '),
    (0x4f, '✗'),
    (0x50, '✓'),
    (0x51, '☒'),
    (0x52, '☑'),
    (0x53, '☒'),
    (0x97, '●'),
    (0x98, '•'),
    (0xa2, '■'),
    (0xa3, '□'),
];

const WEBDINGS: &[(u8, char)] = &[
    (0x20, ' '),
    (0x33, '◀'),
    (0x34, '▶'),
    (0x35, '▲'),
    (0x36, '▼'),
    (0x3c, '■'),
    (0x59, '♥'),
    (0x61, '✔'),
    (0x63, '□'),
    (0x67, '■'),
    (0x6e, '●'),
    (0x72, '✖'),
];

/// The code of `c` in a symbol font: the letter itself or its private-use copy.
fn code(c: char) -> Option<u8> {
    let value = u32::from(c);
    u8::try_from(if (0xf000..=0xf0ff).contains(&value) {
        value - 0xf000
    } else {
        value
    })
    .ok()
}

pub(super) fn is_symbol_family(family: &str) -> bool {
    ["Symbol", "Wingdings", "Wingdings 2", "Webdings"]
        .iter()
        .any(|name| name.eq_ignore_ascii_case(family.trim()))
}

/// The private-use character under which symbol fonts store the glyph for `c`.
pub(super) fn private(c: char) -> Option<char> {
    char::from_u32(0xf000 + u32::from(code(c)?))
}

/// The real character that `c` stands for when written in the symbol font `family`.
pub fn unicode(family: &str, c: char) -> Option<char> {
    let code = code(c)?;
    let family = family.trim().to_ascii_lowercase();
    let table = match family.as_str() {
        "symbol" => {
            return match code {
                0x20..=0x7e => SYMBOL_LOW.chars().nth(usize::from(code - 0x20)),
                0xa0..=0xfe => SYMBOL_HIGH.chars().nth(usize::from(code - 0xa0)),
                _ => None,
            };
        }
        "wingdings" => WINGDINGS,
        "wingdings 2" => WINGDINGS_2,
        "webdings" => WEBDINGS,
        _ => return None,
    };
    let at = table.binary_search_by_key(&code, |entry| entry.0).ok()?;
    Some(table[at].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_letters_and_private_codes() {
        assert_eq!(SYMBOL_LOW.chars().count(), 0x7f - 0x20);
        assert_eq!(SYMBOL_HIGH.chars().count(), 0xff - 0xa0);
        assert_eq!(unicode("Symbol", 'a'), Some('α'));
        assert_eq!(unicode("symbol", '\u{f0b7}'), Some('•'));
        assert_eq!(unicode("Symbol", '\u{f0a3}'), Some('≤'));
        assert_eq!(unicode("Symbol", '\u{f0e5}'), Some('∑'));
        assert_eq!(unicode("Wingdings", '\u{f0a7}'), Some('▪'));
        assert_eq!(unicode("Wingdings", 'ü'), Some('✔'));
        assert_eq!(unicode("Arial", 'a'), None);
        for table in [WINGDINGS, WINGDINGS_2, WEBDINGS] {
            assert!(table.is_sorted_by_key(|entry| entry.0));
        }
    }
}
