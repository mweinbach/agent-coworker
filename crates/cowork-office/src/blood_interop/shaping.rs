//! Fixtures for `blood/drawing_shaping`.
//!
//! Every case is a line: the characters in hexadecimal, and then what the crates make of
//! them, with tabs between. `COWORK_WRITE_SHAPING_CASES=1` also writes far more cases, and
//! cases with fonts of this computer, to `target/shaping/`. The Blood tests read those too
//! when they are there.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use harfrust::{Buffer, Direction, Feature, Font, GlyphId, ShapeOptions, ShaperFont, Tag};
use unicode_bidi::{BidiInfo, Level};
use unicode_linebreak::{BreakOpportunity, break_property, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

use super::expect;

#[path = "shaping/made_fonts.rs"]
mod made_fonts;

/// Numbers that are the same on every computer.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % limit
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

fn wide_cases() -> bool {
    std::env::var_os("COWORK_WRITE_SHAPING_CASES").is_some()
}

fn write_wide(name: &str, made: impl AsRef<[u8]>) {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/shaping");
    std::fs::create_dir_all(&folder).expect("make the folder");
    std::fs::write(folder.join(name), made.as_ref()).expect("write the cases");
}

fn hexadecimal(text: &str) -> String {
    let points: Vec<_> = text.chars().map(|c| format!("{:x}", c as u32)).collect();
    points.join(" ")
}

fn joined<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    let items: Vec<_> = items.into_iter().map(|i| i.to_string()).collect();
    items.join(" ")
}

/// The levels by character, and those of the text as one line, with its base level first.
fn levels(text: &str, base: Option<Level>) -> String {
    let info = BidiInfo::new(text, base);
    let mut out = Vec::new();
    for paragraph in &info.paragraphs {
        let line = info.reordered_levels(paragraph, paragraph.range.clone());
        let by_char = |levels: &[Level]| {
            let chars = text[paragraph.range.clone()].char_indices();
            joined(chars.map(|(i, _)| levels[paragraph.range.start + i].number()))
        };
        out.push(format!(
            "{}:{}:{}",
            paragraph.level.number(),
            by_char(&info.levels),
            by_char(&line)
        ));
    }
    out.join("/")
}

fn text_line(text: &str) -> String {
    let breaks = linebreaks(text).map(|(at, kind)| match kind {
        BreakOpportunity::Mandatory => format!("{at}!"),
        BreakOpportunity::Allowed => at.to_string(),
    });
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        hexadecimal(text),
        levels(text, None),
        levels(text, Some(Level::ltr())),
        levels(text, Some(Level::rtl())),
        joined(breaks),
        joined(text.grapheme_indices(true).map(|(at, _)| at)),
        joined(text.split_word_bound_indices().map(|(at, _)| at)),
    )
}

/// Characters of every kind that the algorithms tell apart.
fn kinds() -> Vec<char> {
    let mut seen = std::collections::BTreeMap::new();
    let mut out = Vec::new();
    for c in (0..0x11_0000).filter_map(char::from_u32) {
        let kind = format!(
            "{:?}{:?}",
            unicode_bidi::bidi_class(c),
            break_property(c as u32)
        );
        let count = seen.entry(kind).or_insert(0);
        if *count < 3 {
            *count += 1;
            out.push(c);
        }
    }
    out.extend(
        "a1.:,;'\"_ \r\n\u{301}\u{200d}\u{ad}אב׳״アカ👩👧🏽🇩🇪🇫한각각कष्\u{9cd}র\u{600}\u{903}[](){}⟨⟩〈〉٠١a1 "
            .chars(),
    );
    out
}

const TEXTS: &[&str] = &[
    "",
    "a",
    "Hello, world! It's 3.14 o'clock (e.g. 1,000.50$).",
    "ABC אבג 123 דהו DEF",
    "car means CAR=\"سيارة\" (١٢٣٫٤٥), 12:30-14:45",
    "אבג (def [ghi] 123) דהו",
    "\u{202b}abc\u{202c} \u{2067}אבג\u{2069} \u{2068}עברית 1\u{2069} \u{202e}abc\u{202c}",
    "a\u{2067}b\u{2066}c\u{2069}א\u{2069}ד",
    "one\r\ntwo\nthree\u{2029}four\u{85}five",
    "नमस्ते दुनिया क्षत्रिय স্ত্রী தமிழ்நாடு",
    "ภาษาไทย ພາສາລາວ ភាសាខ្មែរ မြန်မာဘာသာ",
    "日本語の文章、「引用」です。ー々ッ 中文（测试）",
    "한국어 텍스트 각",
    "👩‍👩‍👧‍👦👍🏽🇩🇪🇫🇷🇪 ☎️ 1️⃣",
    "https://example.com/a-b_c?d=e&f=100%",
    "a\u{ad}b\u{200b}c\u{2060}d\u{a0}e\u{202f}f — g–h…",
    "    trailing   ",
];

fn texts(random: &mut Random, count: usize) -> String {
    let mut out = String::new();
    for text in TEXTS {
        out.push_str(&text_line(text));
    }
    let kinds = kinds();
    let controls: Vec<char> = "\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{200e}\u{200f}\u{61c}"
        .chars()
        .collect();
    let plain: Vec<char> = "aא1٣[]() ,+$\u{301}".chars().collect();
    let tail = kinds.len() - 60;
    for i in 0..count {
        let size = 1 + random.below(24);
        let mut text = String::new();
        for _ in 0..size {
            text.push(match (i % 4, random.below(4)) {
                (0, _) | (1, 0) => random.pick(&kinds),
                (1, _) | (2, 0) => random.pick(&kinds[tail..]),
                (3, 0) => random.pick(&controls),
                _ => random.pick(&plain),
            });
        }
        out.push_str(&text_line(&text));
    }
    out
}

#[test]
fn directions_and_breaks() {
    expect("shaping", "texts.txt", texts(&mut Random(7), 400));
    if wide_cases() {
        write_wide("texts.txt", texts(&mut Random(99), 60_000));
        write_wide("characters.txt", characters());
    }
}

/// What each character does next to a few others, as ranges in which that's the same.
fn characters() -> String {
    const AROUND: [(&str, &str); 14] = [
        ("", ""),
        ("", "\u{301}"),
        ("a", "a"),
        ("1", "1"),
        ("\n", "\n"),
        ("\u{915}\u{94d}", "\u{915}"),
        ("\u{915}", "\u{94d}\u{915}"),
        ("\u{1f600}\u{200d}", "\u{200d}\u{1f600}"),
        ("\u{ac00}", "\u{ac01}"),
        ("\u{1100}", "\u{11a8}"),
        ("\u{30a2}", "\u{30a2}"),
        ("\u{5d0}", "\u{5d0}"),
        ("\u{1f1e9}", "\u{1f1e9}\u{1f1e9}"),
        ("_ ", " _"),
    ];
    let mut out = String::new();
    let (mut start, mut before) = (0, String::new());
    for point in 0..=0x11_0000_u32 {
        let mut now = String::new();
        if let Some(c) = char::from_u32(point) {
            write!(now, "{:?}", unicode_bidi::bidi_class(c)).expect("text");
            for (left, right) in AROUND {
                let text = format!("{left}{c}{right}");
                let place = |at: usize| match at.checked_sub(left.len() + c.len_utf8()) {
                    Some(after) => format!("+{after}"),
                    None => at.to_string(),
                };
                let breaks = linebreaks(&text).filter(|b| b.1 == BreakOpportunity::Allowed);
                now += "|";
                now += &joined(breaks.map(|(at, _)| place(at)));
                now += ",";
                now += &joined(text.grapheme_indices(true).map(|(at, _)| place(at)));
                now += ",";
                now += &joined(text.split_word_bound_indices().map(|(at, _)| place(at)));
            }
        } else if point < 0x11_0000 {
            continue;
        }
        if now != before {
            if point > 0 {
                writeln!(out, "{start:x} {:x}\t{before}", point - 1).expect("text");
            }
            (start, before) = (point, now);
        }
    }
    out
}

// --- Shaping ---

/// Texts that fonts for their scripts have rules for.
const SAMPLES: &[&str] = &[
    "Hello, world! AVAST Tofu To. LTA fi ffi fl office 1/2 3⁄4 12⁄34",
    "Ångström e\u{301}a\u{308}o\u{302}\u{323} ǖ Ấ q\u{307}\u{323} \u{301}x i\u{307}\u{301} Việt Nam ĳ",
    "a\u{200d}b\u{200c}c f\u{200c}i f\u{ad}i a\u{34f}\u{301} no\u{2011}break a\u{2009}b\u{2003}c\u{202f}d\u{3000}e",
    "Съешь же ещё этих мягких французских булок Ї Й и\u{306}",
    "Ελληνικά ἄνθρωπος ὦ ᾳ α\u{301} ϊ\u{301}",
    "السلام عليكم ورحمة الله وبركاته لا إله إلا الله محمد",
    "بِسْمِ اللَّهِ الرَّحْمَٰنِ الرَّحِيمِ ﷽ لآ لأ لإ",
    "پاکستان میں اردو بولی جاتی ہے ٹھیک ہے کیا گھر ڈھونڈ",
    "فارسی می‌خواهم ۱۲۳۴ گچپژ ١٢٫٣",
    "עברית שָׁלוֹם בְּרֵאשִׁית בָּרָא אֱלֹהִים (123) שׁ שׂ",
    "ܫܠܡܐ ܐܪܡܝܐ ܕܒܪܢܫܐ ܩܕܝܫܐ",
    "ދިވެހި ބަސް",
    "ߒߞߏ ߛߓߍ",
    "नमस्ते दुनिया क्षत्रिय हिन्दी में र्क र्कि स्त्री कर्म द्ध्र्य प्रार्थना क़ ट्र ङ्क्ष",
    "মানুষ বাংলা ক্ষ র্ক র্য স্ত্রী কো কৌ ৎ জ্ঞান ব্র",
    "ਪੰਜਾਬੀ ਸ੍ਰੀ ਕ੍ਰਿ ਪ੍ਰ ੴ",
    "ગુજરાતી ક્ષ ર્ક શ્રી દ્ધ પ્ર",
    "ଓଡ଼ିଆ କ୍ଷ ର୍କ ସ୍ତ୍ରୀ କୋ କୌ",
    "தமிழ் ஸ்ரீ கொ கோ கௌ க்ஷ நன்றி",
    "తెలుగు క్ష స్త్రీ ర్క కై కొ జ్ఞ",
    "ಕನ್ನಡ ಕ್ಷ ಸ್ತ್ರೀ ರ್ಕ ಕೊ ಕೋ ಕೀ",
    "മലയാളം ക്ഷ സ്ത്രീ ര്‍ക കൊ കോ കൗ ന്‍ ൻ",
    "සිංහල ක්ෂ ශ්‍රී ර්‍ක කො කෝ කෞ",
    "ภาษาไทย น้ำ ที่ ป่ ปี้ ฐุ ญู ก็ เป็น",
    "ພາສາລາວ ນ້ຳ ທີ່ ຫຼ",
    "བོད་སྐད་ རྒྱལ་པོ་ སྐྱེས་ ཨོཾ་",
    "မြန်မာဘာသာ ကြိုး င်္က က္က ကျွန်ုပ် သြော်",
    "ភាសាខ្មែរ ស្រុក ក្រុង កៅ ខ្ញុំ ត្រី កើ កៀ",
    "한국어 텍스트 \u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} \u{1100}\u{1161}\u{302e}",
    "日本語の文章、「引用」です。か\u{3099}ハ\u{309a} 中文（测试）",
    "ᠮᠣᠩᠭᠣᠯ ᠬᠡᠯᠡ ᠠ᠋ ᠭ᠎ᠠ",
    "ᬅᬓ᭄ᬱᬭ ᬩᬮᬶ ᬓᭀ",
    "ꦗꦮ ꦏ꧀ꦱ ꦏꦺꦴ",
    "👩‍👩‍👧‍👦👍🏽🇩🇪🇫🇷🇪 ☎️ ☎︎ 1️⃣",
    "ⴰⵎⴰⵣⵉⵖ ᚠᚢᚦ 𐌀𐌁 ᐃᓄᒃᑎᑐᑦ ᏣᎳᎩ አማርኛ ქართული Հայերեն",
];

/// What puts letters together in the scripts that are shaped by syllable, and the letters that
/// change the most then. Random text would hardly have them.
const JOINERS: &[char] = &[
    '\u{930}',
    '\u{94d}',
    '\u{93f}',
    '\u{9b0}',
    '\u{9cd}',
    '\u{9bf}',
    '\u{a30}',
    '\u{a4d}',
    '\u{ab0}',
    '\u{acd}',
    '\u{b30}',
    '\u{b4d}',
    '\u{b47}',
    '\u{bb0}',
    '\u{bcd}',
    '\u{bc6}',
    '\u{c30}',
    '\u{c4d}',
    '\u{cb0}',
    '\u{ccd}',
    '\u{d30}',
    '\u{d4d}',
    '\u{d46}',
    '\u{dbb}',
    '\u{dca}',
    '\u{dd9}',
    '\u{101b}',
    '\u{1039}',
    '\u{103a}',
    '\u{103c}',
    '\u{1031}',
    '\u{179a}',
    '\u{17d2}',
    '\u{17c1}',
    '\u{f62}',
    '\u{f90}',
    '\u{fb2}',
    '\u{1b2d}',
    '\u{1b44}',
    '\u{1b3e}',
    '\u{a9ab}',
    '\u{a9c0}',
    '\u{a9ba}',
    '\u{1a60}',
    '\u{1a6e}',
    '\u{11046}',
    '\u{11133}',
    '\u{1112c}',
    '\u{110b9}',
    '\u{114c2}',
    '\u{1163f}',
    '\u{116b6}',
    '\u{11235}',
    '\u{112ea}',
    '\u{11442}',
    '\u{115bf}',
    '\u{111c0}',
    '\u{11c3f}',
    '\u{1172b}',
    '\u{11d45}',
    '\u{11d97}',
    '\u{1bc9d}',
    '\u{13430}',
    '\u{10a3f}',
    '\u{a9bd}',
    '\u{aaf6}',
    '\u{11f42}',
];

/// A font file by the parts that Blood gets: its tables, its characters, and the sizes of its
/// glyphs. Each part is a tag, a length and its bytes, all with the big end first.
struct Parts(Vec<u8>);

impl Parts {
    fn add(&mut self, tag: &[u8; 4], bytes: &[u8]) {
        self.0.extend(tag);
        self.0.extend((bytes.len() as u32).to_be_bytes());
        self.0.extend(bytes);
    }

    fn numbers(&mut self, tag: &[u8; 4], numbers: impl IntoIterator<Item = i32>) {
        let bytes: Vec<u8> = numbers.into_iter().flat_map(i32::to_be_bytes).collect();
        self.add(tag, &bytes);
    }
}

fn number(data: &[u8], at: usize) -> usize {
    let bytes = data.get(at..at + 4).expect("a font file");
    u32::from_be_bytes(bytes.try_into().expect("four bytes")) as usize
}

/// A table of a font as it is in the file.
fn table<'a>(data: &'a [u8], index: u32, tag: &[u8; 4]) -> Option<&'a [u8]> {
    let start = if data.starts_with(b"ttcf") {
        number(data, 12 + index as usize * 4)
    } else {
        0
    };
    let count = number(data, start + 4) >> 16;
    let records = (0..count).map(|i| start + 12 + i * 16);
    let record = records.into_iter().find(|&at| &data[at..at + 4] == tag)?;
    let from = number(data, record + 8);
    data.get(from..from + number(data, record + 12))
}

fn font_parts(data: &[u8], index: u32, font: &Font, texts: &[String]) -> Vec<u8> {
    let mut parts = Parts(Vec::new());
    for tag in [
        b"GSUB", b"GPOS", b"GDEF", b"kern", b"morx", b"kerx", b"ankr", b"feat", b"trak", b"STAT",
    ] {
        if let Some(bytes) = table(data, index, tag) {
            let kept = if tag == b"STAT" { &[] } else { bytes };
            parts.add(tag, kept);
        }
    }
    let shaper = ShaperFont::new(font);
    parts.numbers(b"unit", [i32::from(font.units_per_em())]);
    parts.numbers(
        b"axis",
        font.normalized_coords()
            .iter()
            .map(|c| i32::from(c.to_bits())),
    );
    let chars = (0..0x11_0000_u32).filter_map(|c| Some((c, shaper.nominal_glyph(c)?.to_u32())));
    parts.numbers(
        b"cmap",
        chars.flat_map(|(c, glyph)| [c as i32, glyph as i32]),
    );
    let mut variants = std::collections::BTreeSet::new();
    for text in texts {
        let chars: Vec<u32> = text.chars().map(u32::from).collect();
        for pair in chars.windows(2) {
            if let Some(glyph) = shaper.variation_glyph(pair[0], pair[1]) {
                variants.insert([pair[0] as i32, pair[1] as i32, glyph.to_u32() as i32]);
            }
        }
    }
    parts.numbers(b"vari", variants.into_iter().flatten());
    let glyphs = || (0..font.num_glyphs()).map(GlyphId::new);
    parts.numbers(b"wide", glyphs().map(|glyph| shaper.glyph_h_advance(glyph)));
    let boxes = glyphs().flat_map(|glyph| match shaper.glyph_extents(glyph) {
        Some(e) => [1, e.x_bearing, e.y_bearing, e.width, e.height],
        None => [0; 5],
    });
    parts.numbers(b"size", boxes);
    parts.0
}

/// A text as it is shaped: whether it runs to the left, the features, and the glyphs with their
/// cluster, advance and offsets. A star is for a cluster that a line can't begin with.
fn shaped_line(font: &Font, text: &str, rtl: bool, features: &str) -> String {
    let mut buffer = Buffer::new();
    buffer.push_str(text);
    buffer.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    let mut wanted = Vec::new();
    if features.contains('l') {
        wanted.push(Feature::new(Tag::new(b"liga"), 0, ..));
    }
    if features.contains('k') {
        wanted.push(Feature::new(Tag::new(b"kern"), 0, ..));
    }
    let shaper = ShaperFont::new(font);
    harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().features(&wanted)).expect("shape");
    let glyphs = buffer.glyph_infos().iter().zip(buffer.glyph_positions());
    let glyphs = glyphs.map(|(info, at)| {
        let flag = if info.unsafe_to_break() { "*" } else { "" };
        format!(
            "{}{flag}:{}:{}:{}:{}",
            info.glyph_id, info.cluster, at.x_advance, at.x_offset, at.y_offset
        )
    });
    format!(
        "{}{features}\t{}\t{}{}\n",
        if rtl { "r" } else { "" },
        hexadecimal(text),
        if buffer.allocation_successful() {
            ""
        } else {
            "!"
        },
        joined(glyphs),
    )
}

/// Texts of a font: the samples, and characters that are close to each other.
fn font_texts(font: &Font, random: &mut Random, count: usize) -> Vec<String> {
    let shaper = ShaperFont::new(font);
    let has = |c: char| {
        shaper
            .nominal_glyph(c.into())
            .is_some_and(|glyph| glyph.to_u32() != 0)
    };
    let mut out: Vec<String> = Vec::new();
    for sample in SAMPLES {
        let known = sample.chars().filter(|&c| has(c)).count();
        if known * 2 > sample.chars().count() {
            out.push((*sample).to_owned());
            out.extend(sample.split(' ').map(str::to_owned));
        }
    }
    let chars: Vec<char> = (0..0x11_0000)
        .filter_map(char::from_u32)
        .filter(|&c| has(c))
        .collect();
    if chars.is_empty() {
        return out;
    }
    let common: Vec<char> =
        "  \u{200d}\u{200c}\u{301}\u{323}\u{25cc}\u{34f}\u{fe0f}\u{ad}1٢a.()/⁄\u{a0}\u{2003}\u{640}\u{e0100}"
            .chars()
            .collect();
    let joiners: Vec<char> = JOINERS.iter().copied().filter(|&c| has(c)).collect();
    for i in 0..count {
        let mut at = random.below(chars.len());
        let mut text = String::new();
        for _ in 0..1 + random.below(if i % 8 == 0 { 40 } else { 12 }) {
            let near = |c: &&char| (**c as u32).abs_diff(chars[at] as u32) < 128;
            let joiners: Vec<char> = joiners.iter().filter(near).copied().collect();
            text.push(match random.below(16) {
                0 | 1 => random.pick(&common),
                2 => random.pick(&chars),
                3..=6 if !joiners.is_empty() => random.pick(&joiners),
                _ => {
                    let near = at.saturating_sub(60)..(at + 60).min(chars.len());
                    chars[near.start + random.below(near.len())]
                }
            });
            if random.below(40) == 0 {
                at = random.below(chars.len());
            }
        }
        out.push(text);
        // Another one of only a few characters, so that they meet in many ways.
        let around = |c: &char| (*c as u32).abs_diff(chars[at] as u32) < 64;
        let close: Vec<char> = chars.iter().filter(|c| around(c)).copied().collect();
        let mut few: Vec<char> = (0..5).map(|_| random.pick(&close)).collect();
        few.extend(joiners.iter().filter(|c| around(c)));
        few.push(random.pick(&common));
        if i % 2 == 0 && few.len() > 6 {
            out.push((0..12).map(|_| random.pick(&few)).collect());
        }
    }
    out
}

/// Whether a text is mostly in a script that runs to the left.
fn runs_left(text: &str) -> bool {
    BidiInfo::new(text, None)
        .paragraphs
        .first()
        .is_some_and(|p| p.level.is_rtl())
}

/// Shapes many texts with a font of this computer, for the tests of Blood. Gives false if the
/// font isn't there.
fn write_font(path: &Path, index: u32, name: &str, weight: Option<f32>, count: usize) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let Some(mut font) = Font::new(data.clone(), index) else {
        return false;
    };
    if let Some(weight) = weight {
        font = font
            .instance_builder()
            .variations([(Tag::new(b"wght"), weight)])
            .build();
    }
    let mut random = Random(5 + name.len() as u64);
    let texts = font_texts(&font, &mut random, count);
    write_wide(
        &format!("{name}.font"),
        font_parts(&data, index, &font, &texts),
    );
    let lines = shaped_lines(&font, &texts, &mut random);
    write_wide(&format!("{name}.txt"), lines);
    true
}

fn shaped_lines(font: &Font, texts: &[String], random: &mut Random) -> String {
    let lines = texts.iter().map(|text| {
        // A few in the direction that isn't that of the script.
        let rtl = runs_left(text) != (random.below(8) == 0);
        shaped_line(font, text, rtl, random.pick(&["", "", "", "l", "k", "lk"]))
    });
    lines.collect()
}

/// Fonts made up by chance, each on a line in hexadecimal, and then what is made of texts.
fn made_fonts(seed: u64, count: usize, texts: usize, longest: usize) -> String {
    let mut out = String::new();
    for number in 0..count {
        let made = made_fonts::made_font(seed, number, texts);
        let mut font = Font::new(made.data.clone(), 0).expect("a font");
        if let Some(weight) = made.weight {
            font = font
                .instance_builder()
                .variations([(Tag::new(b"wght"), weight)])
                .build();
        }
        write!(out, "font\t{}\t", made.name).expect("text");
        for byte in font_parts(&made.data, 0, &font, &made.texts) {
            write!(out, "{byte:02x}").expect("text");
        }
        out.push('\n');
        // Some rules write ever more glyphs, until a limit is hit.
        let lines = shaped_lines(&font, &made.texts, &mut Random(seed + 3 + number as u64));
        let short = lines.lines().filter(|line| line.len() < longest);
        short.for_each(|line| writeln!(out, "{line}").expect("text"));
    }
    out
}

#[test]
fn shaping_with_made_up_fonts() {
    expect(
        "shaping",
        "fonts.txt",
        made_fonts(11, made_fonts::KIND_COUNT, 50, 1_000),
    );
    if wide_cases() {
        for part in 0..4 {
            let seed =
                std::env::var("COWORK_SHAPING_SEED").map_or(900, |s| s.parse().expect("a number"));
            write_wide(
                &format!("made-{part}.txt"),
                made_fonts(
                    seed + part * 1_000_000,
                    made_fonts::KIND_COUNT * 10,
                    60,
                    20_000,
                ),
            );
        }
    }
}

#[test]
fn shaping_with_fonts_of_this_computer() {
    if !wide_cases() {
        return;
    }
    let mut names = Vec::new();
    let noto = ttf_noto_sans::REGULAR;
    let folder = std::env::temp_dir().join("cowork-shaping");
    std::fs::create_dir_all(&folder).expect("make the folder");
    std::fs::write(folder.join("NotoSans.ttf"), noto).expect("write the font");
    let count = 1500;
    if write_font(&folder.join("NotoSans.ttf"), 0, "NotoSans", None, count * 2) {
        names.push("NotoSans".to_owned());
    }
    let list = std::env::var("COWORK_SHAPING_FONTS").unwrap_or_default();
    for one in list.split(',').filter(|one| !one.is_empty()) {
        // A path, and after a number sign the number of the font in the file, and a weight.
        let mut parts = one.split('#');
        let path = Path::new(parts.next().expect("a path"));
        let index = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let weight: Option<f32> = parts.next().and_then(|n| n.parse().ok());
        let stem = path
            .file_stem()
            .and_then(|n| n.to_str())
            .expect("a name")
            .replace(' ', "");
        let name = format!(
            "{stem}-{index}{}",
            weight.map_or(String::new(), |w| format!("-{w}"))
        );
        if write_font(path, index, &name, weight, count) {
            names.push(name);
        }
    }
    write_wide("fonts.txt", names.join("\n"));
}
