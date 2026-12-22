//! Text from before Unicode: which characters its bytes stand for.

use std::borrow::Cow;

use encoding_rs::Encoding;

/// The upper half of the DOS code pages for English and Western Europe, which the encoding library
/// does not have.
const DOS_ENGLISH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const DOS_WESTERN: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";

pub const WESTERN: u16 = 1252;
/// Fonts whose bytes are pictures rather than letters.
pub const SYMBOLS: u16 = 42;

/// One byte in Windows-1252.
pub fn western(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

fn encoding(page: u16) -> Option<&'static Encoding> {
    Some(match page {
        866 => encoding_rs::IBM866,
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        10000 => encoding_rs::MACINTOSH,
        10007 => encoding_rs::X_MAC_CYRILLIC,
        20866 => encoding_rs::KOI8_R,
        21866 => encoding_rs::KOI8_U,
        65001 => encoding_rs::UTF_8,
        _ => return None,
    })
}

/// Text in a code page. Pages that are not known read as Windows-1252.
pub fn decode(bytes: &[u8], page: u16) -> Cow<'_, str> {
    if bytes.is_ascii() && page != SYMBOLS {
        return String::from_utf8_lossy(bytes);
    }
    let one_by_one = |of: &dyn Fn(u8) -> char| bytes.iter().map(|b| of(*b)).collect::<String>();
    let dos = |table: &str, byte: u8| match byte.checked_sub(128) {
        Some(index) => table.chars().nth(index.into()).unwrap_or('\u{fffd}'),
        None => char::from(byte),
    };
    match page {
        // Where the characters of these fonts are in Unicode's private area.
        SYMBOLS => one_by_one(&|b| match b {
            0x20..=0xff => char::from_u32(0xf000 + u32::from(b)).unwrap_or(' '),
            _ => char::from(b),
        })
        .into(),
        437 => one_by_one(&|b| dos(DOS_ENGLISH, b)).into(),
        850 | 858 => one_by_one(&|b| dos(DOS_WESTERN, b)).into(),
        _ => match encoding(page) {
            Some(encoding) => encoding.decode_without_bom_handling(bytes).0,
            None => one_by_one(&western).into(),
        },
    }
}

/// The code page of a font's character set.
pub fn of_charset(charset: u8) -> Option<u16> {
    Some(match charset {
        0 => WESTERN,
        2 => SYMBOLS,
        77 => 10000,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        254 => 437,
        255 => 850,
        _ => return None,
    })
}

/// The code page that Windows used for a language.
pub fn of_language(id: u16) -> u16 {
    match id & 0x3ff {
        0x01 | 0x20 | 0x29 => 1256,
        0x02 | 0x19 | 0x22 | 0x23 | 0x2f => 1251,
        // Traditional and simplified Chinese share the lower bits.
        0x04 if matches!(id, 0x0404 | 0x0c04 | 0x1404) => 950,
        0x04 => 936,
        0x05 | 0x0e | 0x15 | 0x18 | 0x1b | 0x1c | 0x24 => 1250,
        // Serbian is written in both; the higher bits say which.
        0x1a if matches!(id, 0x0c1a | 0x1c1a) => 1251,
        0x1a => 1250,
        0x08 => 1253,
        0x0d => 1255,
        0x11 => 932,
        0x12 => 949,
        0x1e => 874,
        0x1f | 0x2c => 1254,
        0x25..=0x27 => 1257,
        0x2a => 1258,
        _ => WESTERN,
    }
}

/// The name of a language that Windows numbers, for the ones people meet.
pub fn language(id: u16) -> Option<&'static str> {
    Some(match id {
        0x0401 => "ar-SA",
        0x0402 => "bg-BG",
        0x0403 => "ca-ES",
        0x0404 => "zh-TW",
        0x0405 => "cs-CZ",
        0x0406 => "da-DK",
        0x0407 => "de-DE",
        0x0807 => "de-CH",
        0x0c07 => "de-AT",
        0x0408 => "el-GR",
        0x0409 => "en-US",
        0x0809 => "en-GB",
        0x0c09 => "en-AU",
        0x1009 => "en-CA",
        0x040a | 0x0c0a => "es-ES",
        0x080a => "es-MX",
        0x040b => "fi-FI",
        0x040c => "fr-FR",
        0x080c => "fr-BE",
        0x0c0c => "fr-CA",
        0x100c => "fr-CH",
        0x040d => "he-IL",
        0x040e => "hu-HU",
        0x0410 => "it-IT",
        0x0411 => "ja-JP",
        0x0412 => "ko-KR",
        0x0413 => "nl-NL",
        0x0813 => "nl-BE",
        0x0414 => "nb-NO",
        0x0415 => "pl-PL",
        0x0416 => "pt-BR",
        0x0816 => "pt-PT",
        0x0418 => "ro-RO",
        0x0419 => "ru-RU",
        0x041a => "hr-HR",
        0x041b => "sk-SK",
        0x041d => "sv-SE",
        0x041e => "th-TH",
        0x041f => "tr-TR",
        0x0421 => "id-ID",
        0x0422 => "uk-UA",
        0x0424 => "sl-SI",
        0x0425 => "et-EE",
        0x0426 => "lv-LV",
        0x0427 => "lt-LT",
        0x042a => "vi-VN",
        0x0804 => "zh-CN",
        _ => return None,
    })
}
