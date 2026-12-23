//! Small fonts made up by chance, with tables of every kind and format that shaping reads. What
//! they do makes no sense for a reader, but it's always the same, and nobody else's work.

use unicode_segmentation::UnicodeSegmentation;

use super::Random;

/// A table that others hang from. Its offsets are filled in when it's written.
#[derive(Default)]
struct Table {
    bytes: Vec<u8>,
    links: Vec<(usize, bool, Table)>,
}

impl Table {
    fn of(words: &[u16]) -> Self {
        let mut table = Self::default();
        table.words(words);
        table
    }

    fn word(&mut self, word: u16) {
        self.bytes.extend(word.to_be_bytes());
    }

    fn words(&mut self, words: &[u16]) {
        for &word in words {
            self.word(word);
        }
    }

    fn signed(&mut self, word: i16) {
        self.bytes.extend(word.to_be_bytes());
    }

    fn long(&mut self, long: u32) {
        self.bytes.extend(long.to_be_bytes());
    }

    fn tag(&mut self, tag: &str) {
        self.bytes.extend(tag.as_bytes());
    }

    fn link(&mut self, to: Table) {
        self.links.push((self.bytes.len(), false, to));
        self.word(0);
    }

    fn far_link(&mut self, to: Table) {
        self.links.push((self.bytes.len(), true, to));
        self.long(0);
    }

    fn finish(self) -> Vec<u8> {
        let mut out = self.bytes;
        for (at, far, table) in self.links {
            out.resize(out.len().next_multiple_of(4), 0);
            let place = out.len() as u32;
            if far {
                out[at..at + 4].copy_from_slice(&place.to_be_bytes());
            } else {
                let near = u16::try_from(place).expect("a small table");
                out[at..at + 2].copy_from_slice(&near.to_be_bytes());
            }
            out.extend(table.finish());
        }
        out
    }
}

/// What a font is made for: its characters, the tags of its script, and features to choose from.
struct Kind {
    name: &'static str,
    chars: &'static str,
    scripts: &'static [&'static str],
    features: &'static str,
}

const COMMON: &str = "ccmp locl rlig calt liga clig rclt rvrn kern mark mkmk dist curs abvm blwm";
const SYLLABLES: &str = "nukt akhn rphf rkrf pref blwf abvf half pstf vatu cjct cfar pres abvs blws psts haln isol init medi fina";

const KINDS: &[Kind] = &[
    Kind {
        name: "Latin",
        chars: "abcefilo\u{e9}\u{f1}12/\u{2044}\u{301}\u{303}\u{323}\u{327}\u{35c}",
        scripts: &["latn"],
        features: "frac numr dnom ltra ltrm",
    },
    Kind {
        name: "Arabic",
        chars: "\u{627}\u{628}\u{62c}\u{62f}\u{631}\u{633}\u{644}\u{645}\u{647}\u{64a}\u{64b}\u{651}\u{650}\u{654}\u{655}\u{640}\u{663}\u{600}\u{200d}",
        scripts: &["arab"],
        features: "isol fina medi init mset stch rtla rtlm",
    },
    Kind {
        name: "Syriac",
        chars: "\u{710}\u{712}\u{713}\u{715}\u{718}\u{72a}\u{71d}\u{71f}\u{730}\u{735}\u{70f}\u{711}",
        scripts: &["syrc"],
        features: "isol fina fin2 fin3 medi med2 init stch",
    },
    Kind {
        name: "Mongolian",
        chars: "\u{1820}\u{1821}\u{1828}\u{182a}\u{1830}\u{180b}\u{180c}\u{180e}\u{1807}\u{1885}\u{18a9}",
        scripts: &["mong"],
        features: SYLLABLES,
    },
    Kind {
        name: "Hebrew",
        chars: "\u{5d0}\u{5d1}\u{5d3}\u{5dc}\u{5e9}\u{5ea}\u{5b7}\u{5b8}\u{5bc}\u{5bf}\u{5c1}\u{5c2}\u{5b0}\u{591}\u{fb2a}\u{fb31}",
        scripts: &["hebr"],
        features: "rtla rtlm",
    },
    Kind {
        name: "Thai",
        chars: "\u{e01}\u{e0d}\u{e10}\u{e1b}\u{e0e}\u{e32}\u{e33}\u{e34}\u{e38}\u{e48}\u{e4c}\u{e4d}\u{e40}",
        scripts: &["thai"],
        features: "",
    },
    Kind {
        name: "Hangul",
        chars: "\u{1100}\u{1102}\u{1113}\u{1161}\u{1163}\u{1176}\u{11a8}\u{11ab}\u{11c3}\u{ac00}\u{ac01}\u{b098}\u{302e}\u{302f}\u{a960}",
        scripts: &["hang", "jamo"],
        features: "ljmo vjmo tjmo",
    },
    Kind {
        name: "Devanagari",
        chars: "\u{915}\u{91c}\u{924}\u{930}\u{932}\u{937}\u{905}\u{93c}\u{93e}\u{93f}\u{940}\u{947}\u{94b}\u{94d}\u{94d}\u{902}\u{903}\u{951}",
        scripts: &["dev2", "deva", "dev3"],
        features: SYLLABLES,
    },
    Kind {
        name: "Bengali",
        chars: "\u{995}\u{9a4}\u{9ac}\u{9af}\u{9b0}\u{985}\u{9bc}\u{9be}\u{9bf}\u{9c7}\u{9cb}\u{9d7}\u{9cd}\u{9cd}\u{982}\u{9ce}\u{9fa}",
        scripts: &["bng2", "beng"],
        features: SYLLABLES,
    },
    Kind {
        name: "Telugu",
        chars: "\u{c15}\u{c24}\u{c30}\u{c32}\u{c37}\u{c05}\u{c3e}\u{c46}\u{c48}\u{c56}\u{c4d}\u{c4d}\u{c02}\u{c03}",
        scripts: &["tel2", "telu"],
        features: SYLLABLES,
    },
    Kind {
        name: "Malayalam",
        chars: "\u{d15}\u{d2f}\u{d30}\u{d32}\u{d35}\u{d05}\u{d3e}\u{d3f}\u{d46}\u{d47}\u{d4a}\u{d57}\u{d4d}\u{d4d}\u{d02}\u{d4e}",
        scripts: &["mlm2", "mlym"],
        features: SYLLABLES,
    },
    Kind {
        name: "Sinhala",
        chars: "\u{d9a}\u{dad}\u{dba}\u{dbb}\u{dbd}\u{d85}\u{dca}\u{dca}\u{dcf}\u{dd2}\u{dd9}\u{dda}\u{ddc}\u{ddd}\u{d82}\u{200d}",
        scripts: &["sinh"],
        features: SYLLABLES,
    },
    Kind {
        name: "Khmer",
        chars: "\u{1780}\u{1781}\u{178a}\u{1794}\u{179a}\u{179f}\u{17d2}\u{17d2}\u{17b6}\u{17b7}\u{17bb}\u{17be}\u{17c1}\u{17c4}\u{17c6}\u{17c9}\u{17cc}\u{17cd}",
        scripts: &["khmr"],
        features: SYLLABLES,
    },
    Kind {
        name: "Myanmar",
        chars: "\u{1000}\u{1004}\u{101b}\u{1010}\u{1025}\u{1039}\u{103a}\u{103b}\u{103c}\u{103d}\u{102d}\u{102f}\u{1031}\u{1032}\u{1036}\u{1037}\u{1038}",
        scripts: &["mym2", "mymr"],
        features: SYLLABLES,
    },
    Kind {
        name: "Javanese",
        chars: "\u{a98f}\u{a9a0}\u{a9ab}\u{a9b1}\u{a984}\u{a9b3}\u{a9b4}\u{a9b6}\u{a9b8}\u{a9ba}\u{a9bb}\u{a9bd}\u{a9bf}\u{a9c0}\u{a9c0}\u{a981}\u{a982}",
        scripts: &["java"],
        features: SYLLABLES,
    },
    Kind {
        name: "Balinese",
        chars: "\u{1b13}\u{1b22}\u{1b2d}\u{1b32}\u{1b05}\u{1b06}\u{1b34}\u{1b35}\u{1b36}\u{1b38}\u{1b3e}\u{1b40}\u{1b44}\u{1b44}\u{1b02}\u{1b03}\u{1b04}",
        scripts: &["bali"],
        features: SYLLABLES,
    },
    Kind {
        name: "Tibetan",
        chars: "\u{f40}\u{f42}\u{f56}\u{f62}\u{f63}\u{f90}\u{f92}\u{fa6}\u{fb2}\u{fb1}\u{f71}\u{f72}\u{f74}\u{f7a}\u{f73}\u{f0b}\u{f43}",
        scripts: &["tibt"],
        features: SYLLABLES,
    },
    Kind {
        name: "Tham",
        chars: "\u{1a20}\u{1a23}\u{1a2f}\u{1a3e}\u{1a55}\u{1a57}\u{1a60}\u{1a60}\u{1a63}\u{1a65}\u{1a69}\u{1a6e}\u{1a74}\u{1a75}\u{1a7a}\u{1a7f}",
        scripts: &["lana"],
        features: SYLLABLES,
    },
    Kind {
        name: "Adlam",
        chars: "\u{1e900}\u{1e904}\u{1e922}\u{1e926}\u{1e928}\u{1e933}\u{1e944}\u{1e945}\u{1e94a}\u{1e94b}\u{1e951}",
        scripts: &["adlm"],
        features: SYLLABLES,
    },
    Kind {
        name: "Hieroglyphs",
        chars: "\u{13000}\u{13001}\u{13080}\u{130b7}\u{13430}\u{13431}\u{13432}\u{13436}\u{13437}\u{13438}\u{1343c}\u{13447}",
        scripts: &["egyp"],
        features: SYLLABLES,
    },
];

pub(super) const KIND_COUNT: usize = KINDS.len();

pub(super) struct MadeFont {
    pub(super) name: String,
    pub(super) data: Vec<u8>,
    pub(super) weight: Option<f32>,
    pub(super) texts: Vec<String>,
}

struct Maker<'a> {
    random: &'a mut Random,
    /// The number of glyphs. Those of the characters come first, after the one for none.
    count: u16,
    marks: Vec<u16>,
    lookups: u16,
    variable: bool,
}

/// How a font sets its glyphs.
#[derive(Clone, Copy, PartialEq)]
enum Engine {
    OpenType,
    Kern,
    Apple,
}

pub(super) fn made_font(seed: u64, number: usize, count: usize) -> MadeFont {
    let kind = &KINDS[number % KINDS.len()];
    let mut random = Random(seed + 1 + number as u64 * 7919);
    for _ in 0..5 {
        random.below(2);
    }
    let mut chars: Vec<char> = kind.chars.chars().chain(" ".chars()).collect();
    for (c, chance) in [('\u{25cc}', 4), ('\u{200c}', 2), ('\u{200d}', 2), ('-', 2)] {
        if random.below(5) < chance {
            chars.push(c);
        }
    }
    chars.sort_unstable();
    chars.dedup();
    let engine = match random.below(8) {
        0 => Engine::Apple,
        1 => Engine::Kern,
        _ => Engine::OpenType,
    };
    let glyphs = 1 + chars.len() as u16 + 10;
    let marks = (1..)
        .zip(&chars)
        .filter(|(_, c)| is_mark(**c))
        .map(|(glyph, _)| glyph)
        .chain(glyphs - 3..glyphs)
        .collect();
    let mut m = Maker {
        variable: random.below(2) == 0,
        random: &mut random,
        count: glyphs,
        marks,
        lookups: 0,
    };
    let mut tables: Vec<(&str, Vec<u8>)> = m.basics(&chars);
    if m.variable {
        tables.push(("fvar", axes()));
    }
    let (has_gdef, twice) = (m.chance(5, 6), m.chance(1, 3));
    if has_gdef {
        tables.push(("GDEF", m.definitions().finish()));
    }
    if engine != Engine::Apple {
        tables.push(("GSUB", m.layout(kind, true).finish()));
    } else {
        tables.push(("morx", m.morphs()));
        tables.push(("feat", feature_names()));
        if m.chance(1, 3) {
            tables.push(("trak", m.tracks()));
        }
    }
    if engine == Engine::OpenType {
        tables.push(("GPOS", m.layout(kind, false).finish()));
    }
    if engine == Engine::Kern || (twice && engine == Engine::Apple) {
        tables.push(("kern", m.old_kerning()));
    }
    if engine == Engine::Apple {
        tables.push(("kerx", m.kerning()));
        tables.push(("ankr", m.anchors().finish()));
    }
    let weight = m
        .variable
        .then(|| m.pick(&[100.0, 250.0, 400.0, 650.0, 900.0]));
    let texts = (0..count).map(|_| m.text(kind, &chars)).collect();
    MadeFont {
        name: format!("{}{number}", kind.name),
        data: font_file(tables),
        weight,
        texts,
    }
}

/// Whether a character belongs to the one before it.
fn is_mark(c: char) -> bool {
    c > '\u{2ff}' && !matches!(c, '\u{200c}' | '\u{200d}') && {
        let pair = format!("a{c}");
        pair.graphemes(true).count() == 1
    }
}

fn font_file(mut tables: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| tag.as_bytes().to_vec());
    let mut out = Table::default();
    out.long(0x0001_0000);
    out.words(&[tables.len() as u16, 0, 0, 0]);
    let mut at = 12 + tables.len() * 16;
    for (tag, bytes) in &tables {
        out.tag(tag);
        out.long(0);
        out.long(at as u32);
        out.long(bytes.len() as u32);
        at = (at + bytes.len()).next_multiple_of(4);
    }
    for (_, bytes) in &tables {
        out.bytes.extend(bytes);
        out.bytes.resize(out.bytes.len().next_multiple_of(4), 0);
    }
    out.bytes
}

/// One axis for the weight.
fn axes() -> Vec<u8> {
    let mut out = Table::of(&[1, 0, 16, 2, 1, 20, 0, 8]);
    out.tag("wght");
    for value in [100, 400, 900] {
        out.long(value << 16);
    }
    out.words(&[0, 256]);
    out.finish()
}

/// The features that `morx` may turn on.
fn feature_names() -> Vec<u8> {
    let mut out = Table::of(&[1, 0, 4, 0, 0, 0]);
    for (feature, settings) in [
        (1, &[2_u16, 3][..]),
        (3, &[0, 3]),
        (36, &[0, 1]),
        (37, &[0, 1]),
    ] {
        out.words(&[feature, settings.len() as u16]);
        let mut names = Table::default();
        for &setting in settings {
            names.words(&[setting, 256]);
        }
        out.far_link(names);
        out.words(&[if feature > 3 { 0x8000 } else { 0 }, 256]);
    }
    out.finish()
}

impl Maker<'_> {
    fn chance(&mut self, of: usize, out_of: usize) -> bool {
        self.random.below(out_of) < of
    }

    fn below(&mut self, limit: u16) -> u16 {
        self.random.below(limit as usize) as u16
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        self.random.pick(from)
    }

    fn glyph(&mut self) -> u16 {
        1 + self.below(self.count - 1)
    }

    /// Some glyphs, sorted: about one in `share`, and at least one.
    fn some(&mut self, share: usize) -> Vec<u16> {
        let mut out: Vec<u16> = (1..self.count)
            .filter(|_| self.random.below(share) == 0)
            .collect();
        if out.is_empty() {
            out.push(self.glyph());
        }
        out
    }

    fn some_marks(&mut self) -> Vec<u16> {
        let marks = self.marks.clone();
        let some: Vec<u16> = marks
            .iter()
            .copied()
            .filter(|_| self.chance(3, 4))
            .collect();
        if some.is_empty() { marks } else { some }
    }

    fn some_bases(&mut self) -> Vec<u16> {
        let bases: Vec<u16> = (1..self.count)
            .filter(|g| !self.marks.contains(g))
            .collect();
        let some: Vec<u16> = bases
            .iter()
            .copied()
            .filter(|_| self.chance(3, 4))
            .collect();
        if some.is_empty() { bases } else { some }
    }

    fn text(&mut self, kind: &Kind, chars: &[char]) -> String {
        let own: Vec<char> = kind.chars.chars().collect();
        let few: Vec<char> = (0..4).map(|_| self.pick(&own)).collect();
        let common: Vec<char> = "  \u{200d}\u{200c}\u{25cc}\u{34f}\u{ad}\u{301}-"
            .chars()
            .collect();
        let most = if self.chance(1, 8) { 24 } else { 9 };
        let size = 1 + self.random.below(most);
        let only_few = self.chance(1, 3);
        (0..size)
            .map(|_| match self.random.below(10) {
                0 => self.pick(&common),
                1 => self.pick(chars),
                _ if only_few => self.pick(&few),
                _ => self.pick(&own),
            })
            .collect()
    }

    // --- The tables that every font has ---

    fn basics(&mut self, chars: &[char]) -> Vec<(&'static str, Vec<u8>)> {
        let mut head = vec![0; 54];
        head[1] = 1;
        head[12..16].copy_from_slice(&0x5f0f_3cf5_u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
        let mut most = vec![0; 32];
        most[1] = 1;
        most[4..6].copy_from_slice(&self.count.to_be_bytes());
        let mut lines = vec![0; 36];
        lines[1] = 1;
        lines[34..36].copy_from_slice(&self.count.to_be_bytes());
        let (mut wide, mut places, mut shapes) =
            (Table::default(), Table::default(), Table::default());
        for glyph in 0..self.count {
            let mark = self.marks.contains(&glyph);
            wide.word(if mark && self.chance(1, 2) {
                0
            } else {
                300 + self.below(500)
            });
            wide.word(0);
            places.word((shapes.bytes.len() / 2) as u16);
            if self.chance(1, 8) {
                continue;
            }
            // A single point, in a box of any size.
            let (x, y) = (self.below(200) as i16 - 100, self.below(900) as i16 - 200);
            let (width, height) = (self.below(600) as i16, self.below(500) as i16);
            shapes.word(1);
            for side in [x, y, x + width, y + height] {
                shapes.signed(side);
            }
            shapes.words(&[0, 0]);
            shapes.bytes.push(1);
            shapes.signed(x);
            shapes.signed(y);
            shapes.bytes.push(0);
        }
        places.word((shapes.bytes.len() / 2) as u16);
        vec![
            ("head", head),
            ("maxp", most),
            ("hhea", lines),
            ("hmtx", wide.bytes),
            ("loca", places.bytes),
            ("glyf", shapes.bytes),
            ("cmap", self.characters(chars).finish()),
        ]
    }

    fn characters(&mut self, chars: &[char]) -> Table {
        let mut groups = Table::of(&[12, 0]);
        groups.long(16 + chars.len() as u32 * 12);
        groups.long(0);
        groups.long(chars.len() as u32);
        for (glyph, &c) in (1..).zip(chars) {
            for long in [c as u32, c as u32, glyph] {
                groups.long(long);
            }
        }
        let mut variants = Table::of(&[14]);
        variants.long(0);
        variants.long(1);
        variants.bytes.extend([0, 0xfe, 0x00]);
        variants.long(0);
        let mut mapped = Table::default();
        mapped.long(1);
        mapped.bytes.extend(&(chars[1] as u32).to_be_bytes()[1..]);
        mapped.word(self.glyph());
        variants.far_link(mapped);
        let mut variants = variants.finish();
        let length = variants.len() as u32;
        variants[2..6].copy_from_slice(&length.to_be_bytes());
        let mut out = Table::of(&[0, 2, 0, 5]);
        out.far_link(Table {
            bytes: variants,
            links: Vec::new(),
        });
        out.words(&[3, 10]);
        out.far_link(groups);
        out
    }

    // --- What OpenType tables share ---

    fn coverage(&mut self, glyphs: &[u16]) -> Table {
        if self.chance(1, 2) {
            let mut out = Table::of(&[1, glyphs.len() as u16]);
            out.words(glyphs);
            return out;
        }
        let mut rows: Vec<[u16; 3]> = Vec::new();
        for (index, &glyph) in (0..).zip(glyphs) {
            match rows.last_mut() {
                Some(row) if row[1] + 1 == glyph => row[1] = glyph,
                _ => rows.push([glyph, glyph, index]),
            }
        }
        let mut out = Table::of(&[2, rows.len() as u16]);
        out.words(rows.as_flattened());
        out
    }

    /// Puts every glyph in one of some classes.
    fn classes(&mut self, count: u16) -> Table {
        let classes: Vec<u16> = (0..self.count).map(|_| self.below(count)).collect();
        self.class_table(&classes)
    }

    fn class_table(&mut self, classes: &[u16]) -> Table {
        if self.chance(1, 2) {
            let mut out = Table::of(&[1, 1, classes.len() as u16 - 1]);
            out.words(&classes[1..]);
            return out;
        }
        let mut rows: Vec<[u16; 3]> = Vec::new();
        for (glyph, &class) in (0..).zip(classes) {
            match rows.last_mut() {
                Some(row) if row[1] + 1 == glyph && row[2] == class => row[1] = glyph,
                _ if class == 0 => {}
                _ => rows.push([glyph, glyph, class]),
            }
        }
        let mut out = Table::of(&[2, rows.len() as u16]);
        out.words(rows.as_flattened());
        out
    }

    fn definitions(&mut self) -> Table {
        let kinds: Vec<u16> = (0..self.count)
            .map(|glyph| match self.random.below(12) {
                0 => self.below(5),
                1 => 2,
                _ if self.marks.contains(&glyph) => 3,
                _ => 1,
            })
            .collect();
        let mut out = Table::of(&[1, 3]);
        let kinds = self.class_table(&kinds);
        out.link(kinds);
        out.words(&[0, 0]);
        let attached = self.classes(3);
        out.link(attached);
        let mut sets = Table::of(&[1, 2]);
        for _ in 0..2 {
            let glyphs = self.some_marks();
            let set = self.coverage(&glyphs);
            sets.far_link(set);
        }
        out.link(sets);
        out.far_link(self.variations());
        out
    }

    /// How values change with the weight: four rows for two regions.
    fn variations(&mut self) -> Table {
        let mut out = Table::of(&[1]);
        let mut regions = Table::of(&[1, 2]);
        for part in [0xc000_u16, 0xc000, 0, 0, 0x4000, 0x4000] {
            regions.word(part);
        }
        out.far_link(regions);
        out.word(1);
        let mut rows = Table::of(&[4, 1, 2, 0, 1]);
        for _ in 0..4 {
            rows.signed(self.below(400) as i16 - 200);
            rows.bytes.push(self.below(256) as u8);
        }
        out.far_link(rows);
        out
    }

    fn layout(&mut self, kind: &Kind, replaces: bool) -> Table {
        self.lookups = 10 + self.below(10);
        let pool: Vec<&str> = COMMON
            .split(' ')
            .chain(kind.features.split(' '))
            .filter(|tag| !tag.is_empty())
            .collect();
        let mut tags: Vec<&str> = pool.iter().copied().filter(|_| self.chance(2, 3)).collect();
        tags.sort_unstable();
        tags.dedup();
        let mut features = Table::of(&[tags.len() as u16]);
        for tag in &tags {
            features.tag(tag);
            let feature = self.feature();
            features.link(feature);
        }
        let mut scripts: Vec<&str> = kind
            .scripts
            .iter()
            .copied()
            .filter(|_| self.chance(2, 3))
            .collect();
        scripts.push("DFLT");
        scripts.sort_unstable();
        let mut list = Table::of(&[scripts.len() as u16]);
        for script in scripts {
            list.tag(script);
            let mut languages = Table::default();
            let required = if self.chance(1, 4) {
                self.below(tags.len() as u16)
            } else {
                0xffff
            };
            let mut plain = Table::of(&[0, required, tags.len() as u16]);
            plain.words(&(0..tags.len() as u16).collect::<Vec<_>>());
            languages.link(plain);
            languages.word(0);
            list.link(languages);
        }
        let mut lookups = Table::of(&[self.lookups]);
        for _ in 0..self.lookups {
            let lookup = self.lookup(replaces);
            lookups.link(lookup);
        }
        let varies = self.variable && self.chance(1, 2);
        let mut out = Table::of(&[1, u16::from(varies)]);
        out.link(list);
        out.link(features);
        out.link(lookups);
        if varies {
            out.far_link(self.other_features(tags.len() as u16));
        }
        out
    }

    fn feature(&mut self) -> Table {
        let mut lookups: Vec<u16> = (0..1 + self.below(2))
            .map(|_| self.below(self.lookups))
            .collect();
        lookups.sort_unstable();
        lookups.dedup();
        let mut out = Table::of(&[0, lookups.len() as u16]);
        out.words(&lookups);
        out
    }

    /// Features that do something else for a range of the weight.
    fn other_features(&mut self, count: u16) -> Table {
        let mut out = Table::of(&[1, 0, 0, 2]);
        for range in [[0x2000, 0x4000], [0xc000, 0xf000_u16]] {
            let mut conditions = Table::of(&[1]);
            conditions.far_link(Table::of(&[1, 0, range[0], range[1]]));
            out.far_link(conditions);
            let changed: Vec<u16> = (0..count).filter(|_| self.chance(1, 3)).collect();
            let mut others = Table::of(&[1, 0, changed.len() as u16]);
            for index in changed {
                others.word(index);
                let feature = self.feature();
                others.far_link(feature);
            }
            out.far_link(others);
        }
        out
    }

    fn lookup(&mut self, replaces: bool) -> Table {
        let kind = if replaces {
            self.pick(&[1, 1, 2, 3, 4, 4, 4, 5, 6, 6, 8])
        } else {
            self.pick(&[1, 2, 2, 3, 4, 4, 5, 6, 6, 7, 8])
        };
        let mut flags = 0;
        if self.chance(1, 3) {
            flags = self.pick(&[1, 2, 4, 8, 8, 8, 0x10, 0x10, 0x100, 0x200]);
        }
        if kind == 3 && !replaces {
            flags |= self.below(2);
        }
        let far = self.chance(1, 6);
        let count = 1 + self.below(2);
        let wrapper = if replaces { 7 } else { 9 };
        let mut out = Table::of(&[if far { wrapper } else { kind }, flags, count]);
        for _ in 0..count {
            let table = if replaces {
                self.replacement(kind)
            } else {
                self.placement(kind)
            };
            if far {
                let mut wrapped = Table::of(&[1, kind]);
                wrapped.far_link(table);
                out.link(wrapped);
            } else {
                out.link(table);
            }
        }
        if flags & 0x10 != 0 {
            out.word(self.below(2));
        }
        out
    }

    /// What a rule does: at a place in its text, the lookup of a number.
    fn actions(&mut self, places: u16) -> Vec<u16> {
        (0..self.below(3))
            .flat_map(|_| [self.below(places), self.below(self.lookups)])
            .collect()
    }

    /// A rule of glyphs or classes below `limit`, with what's before and after them if `around`.
    fn rule(&mut self, limit: u16, around: bool) -> Table {
        let mut out = Table::default();
        let size = 1 + self.below(3);
        let actions = self.actions(size);
        let list =
            |count: u16, m: &mut Self| -> Vec<u16> { (0..count).map(|_| m.below(limit)).collect() };
        if around {
            let before = self.below(2);
            out.word(before);
            out.words(&list(before, self));
        }
        out.word(size);
        if !around {
            out.word(actions.len() as u16 / 2);
        }
        out.words(&list(size - 1, self));
        if around {
            let after = self.below(2);
            out.word(after);
            out.words(&list(after, self));
            out.word(actions.len() as u16 / 2);
        }
        out.words(&actions);
        out
    }

    fn rules(&mut self, out: &mut Table, sets: u16, limit: u16, around: bool) {
        out.word(sets);
        for _ in 0..sets {
            if self.chance(1, 5) {
                out.word(0);
                continue;
            }
            let count = 1 + self.below(3);
            let mut set = Table::of(&[count]);
            for _ in 0..count {
                let rule = self.rule(limit, around);
                set.link(rule);
            }
            out.link(set);
        }
    }

    fn context(&mut self, around: bool) -> Table {
        let format = 1 + self.below(3);
        let mut out = Table::of(&[format]);
        if format == 3 {
            let size = 1 + self.below(3);
            let actions = self.actions(size);
            if around {
                self.coverages(&mut out, 1);
                out.word(size);
            } else {
                out.words(&[size, actions.len() as u16 / 2]);
            }
            for _ in 0..size {
                let glyphs = self.some(2);
                let table = self.coverage(&glyphs);
                out.link(table);
            }
            if around {
                self.coverages(&mut out, 1);
                out.word(actions.len() as u16 / 2);
            }
            out.words(&actions);
            return out;
        }
        let glyphs = self.some(2);
        let table = self.coverage(&glyphs);
        out.link(table);
        if format == 1 {
            self.rules(&mut out, glyphs.len() as u16, self.count, around);
        } else {
            for _ in 0..if around { 3 } else { 1 } {
                let classes = self.classes(3);
                out.link(classes);
            }
            self.rules(&mut out, 3, 3, around);
        }
        out
    }

    fn coverages(&mut self, out: &mut Table, most: u16) {
        let count = self.below(most + 1);
        out.word(count);
        for _ in 0..count {
            let glyphs = self.some(2);
            let table = self.coverage(&glyphs);
            out.link(table);
        }
    }

    // --- GSUB ---

    fn replacement(&mut self, kind: u16) -> Table {
        match kind {
            5 => return self.context(false),
            6 => return self.context(true),
            _ => {}
        }
        let glyphs = self.some(3);
        let coverage = self.coverage(&glyphs);
        let count = glyphs.len() as u16;
        let mut out = Table::of(&[1]);
        match kind {
            1 if self.chance(1, 3) => {
                out.link(coverage);
                // May well be behind the last glyph, or before the first.
                out.signed(self.below(7) as i16 - 3);
            }
            1 => {
                out = Table::of(&[2]);
                out.link(coverage);
                out.word(count);
                for _ in 0..count {
                    out.word(self.glyph());
                }
            }
            2 | 3 => {
                out.link(coverage);
                out.word(count);
                for _ in 0..count {
                    let size = if kind == 2 {
                        self.below(4)
                    } else {
                        1 + self.below(3)
                    };
                    let mut list = Table::of(&[size]);
                    for _ in 0..size {
                        list.word(self.glyph());
                    }
                    out.link(list);
                }
            }
            4 => {
                out.link(coverage);
                out.word(count);
                for _ in 0..count {
                    let ligatures = 1 + self.below(4);
                    let mut set = Table::of(&[ligatures]);
                    for _ in 0..ligatures {
                        let size = self.pick(&[1, 2, 2, 2, 3]);
                        let mut ligature = Table::of(&[self.glyph(), size]);
                        for _ in 1..size {
                            ligature.word(self.glyph());
                        }
                        set.link(ligature);
                    }
                    out.link(set);
                }
            }
            _ => {
                out.link(coverage);
                self.coverages(&mut out, 1);
                self.coverages(&mut out, 1);
                out.word(count);
                for _ in 0..count {
                    out.word(self.glyph());
                }
            }
        }
        out
    }

    // --- GPOS ---

    fn length(&mut self) -> i16 {
        self.below(400) as i16 - 200
    }

    /// A change of a value for sizes in pixels, or with the weight.
    fn device(&mut self) -> Table {
        if self.chance(3, 4) {
            Table::of(&[0, self.below(5), 0x8000])
        } else {
            Table::of(&[10, 13, 1 + self.below(2), 0x1234])
        }
    }

    fn value_format(&mut self) -> u16 {
        let plain = self.pick(&[1, 2, 4, 4, 5, 7, 15, 0]);
        if self.chance(1, 4) {
            plain | (self.below(8) << 4)
        } else {
            plain
        }
    }

    fn value(&mut self, out: &mut Table, format: u16) {
        for bit in 0..8 {
            if format & (1 << bit) == 0 {
                continue;
            }
            if bit < 4 {
                out.signed(self.length());
            } else if self.chance(1, 4) {
                out.word(0);
            } else {
                let device = self.device();
                out.link(device);
            }
        }
    }

    fn anchor(&mut self) -> Table {
        let format = 1 + self.below(3);
        let mut out = Table::of(&[format]);
        out.signed(self.length());
        out.signed(self.length());
        match format {
            2 => out.word(0),
            3 => {
                for _ in 0..2 {
                    let device = self.device();
                    out.link(device);
                }
            }
            _ => {}
        }
        out
    }

    fn anchor_or_none(&mut self, out: &mut Table) {
        if self.chance(1, 6) {
            out.word(0);
        } else {
            let anchor = self.anchor();
            out.link(anchor);
        }
    }

    fn placement(&mut self, kind: u16) -> Table {
        match kind {
            1 => self.single_place(),
            2 => self.pairs(),
            3 => {
                let glyphs = self.some(2);
                let mut out = Table::of(&[1]);
                let coverage = self.coverage(&glyphs);
                out.link(coverage);
                out.word(glyphs.len() as u16);
                for _ in 0..glyphs.len() * 2 {
                    self.anchor_or_none(&mut out);
                }
                out
            }
            7 => self.context(false),
            8 => self.context(true),
            _ => self.mark_places(kind),
        }
    }

    fn single_place(&mut self) -> Table {
        let glyphs = self.some(3);
        let coverage = self.coverage(&glyphs);
        let format = self.value_format();
        let many = self.chance(1, 2);
        let mut out = Table::of(&[1 + u16::from(many)]);
        out.link(coverage);
        out.word(format);
        if many {
            out.word(glyphs.len() as u16);
        }
        for _ in 0..if many { glyphs.len() } else { 1 } {
            self.value(&mut out, format);
        }
        out
    }

    fn pairs(&mut self) -> Table {
        let glyphs = self.some(2);
        let coverage = self.coverage(&glyphs);
        let formats = [
            self.value_format(),
            if self.chance(1, 2) {
                0
            } else {
                self.value_format()
            },
        ];
        if self.chance(1, 2) {
            let mut out = Table::of(&[2]);
            out.link(coverage);
            out.words(&formats);
            for _ in 0..2 {
                let classes = self.classes(3);
                out.link(classes);
            }
            out.words(&[3, 3]);
            for _ in 0..9 {
                self.value(&mut out, formats[0]);
                self.value(&mut out, formats[1]);
            }
            return out;
        }
        let mut out = Table::of(&[1]);
        out.link(coverage);
        out.words(&formats);
        out.word(glyphs.len() as u16);
        for _ in 0..glyphs.len() {
            let seconds = self.some(3);
            let mut set = Table::of(&[seconds.len() as u16]);
            for second in seconds {
                set.word(second);
                self.value(&mut set, formats[0]);
                self.value(&mut set, formats[1]);
            }
            out.link(set);
        }
        out
    }

    /// Marks on letters, on ligatures, or on other marks.
    fn mark_places(&mut self, kind: u16) -> Table {
        let marks = self.some_marks();
        let under = if kind == 6 {
            self.some_marks()
        } else {
            self.some_bases()
        };
        let mut out = Table::of(&[1]);
        let table = self.coverage(&marks);
        out.link(table);
        let table = self.coverage(&under);
        out.link(table);
        out.word(2);
        let mut list = Table::of(&[marks.len() as u16]);
        for _ in &marks {
            list.word(self.below(2));
            let anchor = self.anchor();
            list.link(anchor);
        }
        out.link(list);
        let mut list = Table::of(&[under.len() as u16]);
        for _ in &under {
            if kind == 5 {
                let parts = 1 + self.below(3);
                let mut ligature = Table::of(&[parts]);
                for _ in 0..parts * 2 {
                    self.anchor_or_none(&mut ligature);
                }
                list.link(ligature);
            } else {
                self.anchor_or_none(&mut list);
                self.anchor_or_none(&mut list);
            }
        }
        out.link(list);
        out
    }

    // --- kern ---

    fn pair_list(&mut self) -> Vec<[u16; 3]> {
        let mut pairs: Vec<[u16; 3]> = (0..60)
            .map(|_| [self.glyph(), self.glyph(), self.length() as u16])
            .collect();
        pairs.sort_unstable();
        pairs.dedup_by_key(|pair| (pair[0], pair[1]));
        pairs
    }

    fn old_kerning(&mut self) -> Vec<u8> {
        let apple = self.chance(1, 2);
        let count = 1 + self.below(3);
        let mut out = if apple {
            Table::of(&[1, 0, 0, count])
        } else {
            Table::of(&[0, count])
        };
        for _ in 0..count {
            let format = if apple {
                self.below(4)
            } else {
                self.pick(&[0, 0, 2])
            };
            let header = if apple { 8 } else { 6 };
            let body = match format {
                0 => {
                    let pairs = self.pair_list();
                    let mut body = Table::of(&[pairs.len() as u16, 0, 0, 0]);
                    body.words(pairs.as_flattened());
                    body
                }
                1 => self.old_machine(),
                2 => self.old_classes(header),
                _ => {
                    let mut body = Table::of(&[self.count, 0x0403, 0x0300]);
                    // Four values, three classes on both sides.
                    body.bytes.truncate(2);
                    body.bytes.extend([4, 3, 3, 0]);
                    for _ in 0..4 {
                        body.signed(self.length());
                    }
                    for limit in [3; 2] {
                        for _ in 0..self.count {
                            body.bytes.push(self.below(limit) as u8);
                        }
                    }
                    for _ in 0..9 {
                        body.bytes.push(self.below(4) as u8);
                    }
                    body
                }
            }
            .finish();
            let across = self.chance(1, 5);
            let length = body.len() as u32 + header as u32;
            if apple {
                out.long(length);
                out.word(format | if across { 0x4000 } else { 0 });
                out.word(0);
            } else {
                out.words(&[
                    0,
                    length as u16,
                    (format << 8) | 1 | if across { 4 } else { 0 },
                ]);
            }
            out.bytes.extend(body);
        }
        out.bytes
    }

    /// Kerning by classes, whose offsets count from the header.
    fn old_classes(&mut self, header: u16) -> Table {
        let glyphs = self.count - 1;
        let (left, right) = (header + 8, header + 8 + 4 + glyphs * 2);
        let list = right + 4 + glyphs * 2;
        let mut out = Table::of(&[6, left, right, list]);
        for side in 0..2 {
            out.words(&[1, glyphs]);
            for _ in 0..glyphs {
                let class = self.below(3);
                out.word(if side == 0 {
                    list + class * 6
                } else {
                    class * 2
                });
            }
        }
        for _ in 0..9 {
            out.signed(self.length());
        }
        out
    }

    fn old_machine(&mut self) -> Table {
        const CLASSES: u16 = 7;
        const ROWS: u16 = 4;
        let list = 8 + 4 + self.count - 1;
        let rows = list.next_multiple_of(2);
        let entries = rows + ROWS * CLASSES;
        let values = entries + 6 * 4;
        let mut out = Table::of(&[CLASSES, 8, rows, entries, 1, self.count - 1]);
        for _ in 1..self.count {
            out.bytes.push(self.pick(&[1, 4, 5, 6]));
        }
        out.bytes.resize(rows as usize, 0);
        for _ in 0..ROWS * CLASSES {
            out.bytes.push(self.below(6) as u8);
        }
        for i in 0..6 {
            let next = rows
                + if i == 0 {
                    0
                } else {
                    self.below(ROWS) * CLASSES
                };
            let mut flags = self.pick(&[0, 0x8000, 0x8000]);
            if self.chance(1, 8) {
                flags |= 0x4000;
            }
            if i > 2 {
                flags |= values + self.below(4) * 2;
            }
            out.words(&[next, flags]);
        }
        for _ in 0..12 {
            let last = u16::from(self.chance(1, 2));
            out.word((self.length() as u16 & !1) | last);
        }
        out.word(1);
        out
    }

    // --- morx, kerx and ankr ---

    /// A table with a value for some glyphs, in one of its formats.
    fn values(&mut self, values: &[Option<u16>]) -> Table {
        let known: Vec<(u16, u16)> = (0..)
            .zip(values)
            .filter_map(|(g, v)| Some((g, (*v)?)))
            .collect();
        let (Some(first), Some(last)) = (known.first(), known.last()) else {
            return Table::of(&[8, 0, 0]);
        };
        let whole = first.0..=last.0;
        let filled = || whole.clone().map(|g| values[g as usize].unwrap_or(0));
        let count = last.0 - first.0 + 1;
        let search = |units: usize, size: u16| [size, units as u16, 0, 0, 0];
        match self.below(6) {
            0 => {
                let mut out = Table::of(&[0]);
                out.words(&values.iter().map(|v| v.unwrap_or(0)).collect::<Vec<_>>());
                out
            }
            1 => {
                let mut rows: Vec<[u16; 3]> = Vec::new();
                for (glyph, value) in known {
                    match rows.last_mut() {
                        Some(row) if row[0] + 1 == glyph && row[2] == value => row[0] = glyph,
                        _ => rows.push([glyph, glyph, value]),
                    }
                }
                let mut out = Table::of(&[2]);
                out.words(&search(rows.len(), 6));
                out.words(rows.as_flattened());
                out
            }
            2 => {
                let mut rows: Vec<(u16, u16, Vec<u16>)> = Vec::new();
                for (glyph, value) in known {
                    match rows.last_mut() {
                        Some(row) if row.0 + 1 == glyph => {
                            row.0 = glyph;
                            row.2.push(value);
                        }
                        _ => rows.push((glyph, glyph, vec![value])),
                    }
                }
                let mut out = Table::of(&[4]);
                out.words(&search(rows.len(), 6));
                for (last, first, values) in rows {
                    out.words(&[last, first]);
                    out.link(Table::of(&values));
                }
                out
            }
            3 => {
                let mut out = Table::of(&[6]);
                out.words(&search(known.len(), 4));
                for (glyph, value) in known {
                    out.words(&[glyph, value]);
                }
                out
            }
            4 => {
                let mut out = Table::of(&[8, first.0, count]);
                out.words(&filled().collect::<Vec<_>>());
                out
            }
            _ => {
                let mut out = Table::of(&[10, 2, first.0, count]);
                out.words(&filled().collect::<Vec<_>>());
                out
            }
        }
    }

    fn some_values(&mut self, share: usize, value: impl Fn(&mut Self) -> u16) -> Table {
        let values: Vec<Option<u16>> = (0..self.count)
            .map(|glyph| (glyph > 0 && self.chance(1, share)).then(|| value(self)))
            .collect();
        self.values(&values)
    }

    /// A state machine. `entry` gives the flags and what comes after them.
    fn machine(&mut self, entry: impl Fn(&mut Self) -> Vec<u16>) -> Table {
        const CLASSES: u32 = 7;
        const ROWS: u32 = 4;
        let mut out = Table::default();
        out.long(CLASSES);
        let classes = self.some_values(1, |m| m.pick(&[1, 4, 5, 6]));
        out.far_link(classes);
        let mut rows = Table::default();
        for _ in 0..ROWS * CLASSES {
            rows.word(self.below(8));
        }
        out.far_link(rows);
        let mut entries = Table::default();
        for i in 0..8 {
            entries.word(if i == 0 { 0 } else { self.below(ROWS as u16) });
            entries.words(&entry(self));
        }
        out.far_link(entries);
        out
    }

    fn maybe(&mut self, limit: u16) -> u16 {
        if self.chance(1, 2) {
            0xffff
        } else {
            self.below(limit)
        }
    }

    fn step_flags(&mut self) -> u16 {
        self.pick(&[0, 0x8000]) | if self.chance(1, 10) { 0x4000 } else { 0 }
    }

    fn morphs(&mut self) -> Vec<u8> {
        let chains = 1 + self.below(2);
        let mut out = Table::of(&[2, 0, 0, chains]);
        for _ in 0..chains {
            let count = 2 + self.below(4);
            let mut body = Table::default();
            for (feature, setting) in [(1, 2), (1, 3), (37, 1)] {
                body.words(&[feature, setting]);
                body.long(if setting == 3 { 0 } else { 2 });
                body.long(if setting == 3 { !2 } else { u32::MAX });
            }
            for _ in 0..count {
                let kind = self.pick(&[0, 1, 2, 2, 4, 5]);
                let table = self.morph(kind).finish();
                body.long(table.len() as u32 + 12);
                let ways = self.pick(&[0x2000_0000, 0, 0, 0x4000_0000, 0x1000_0000, 0x5000_0000]);
                body.long(ways | u32::from(kind));
                body.long(self.pick(&[1, 1, 1, 2, 4]));
                body.bytes.extend(table);
            }
            out.long(3);
            out.long(body.bytes.len() as u32 + 16);
            out.long(3);
            out.long(u32::from(count));
            out.bytes.extend(body.bytes);
        }
        out.bytes
    }

    fn morph(&mut self, kind: u16) -> Table {
        match kind {
            0 => self.machine(|m| {
                let ends = m.pick(&[0, 0x2000, 0x2000]);
                let verb = if m.chance(1, 2) { m.below(16) } else { 0 };
                vec![m.step_flags() | ends | verb]
            }),
            1 => {
                let mut out = self.machine(|m| vec![m.step_flags(), m.maybe(3), m.maybe(3)]);
                let mut lists = Table::default();
                for _ in 0..3 {
                    let list =
                        self.some_values(2, |m| if m.chance(1, 9) { 0xffff } else { m.glyph() });
                    lists.far_link(list);
                }
                out.far_link(lists);
                out
            }
            2 => {
                let mut out = self.machine(|m| {
                    let acts = m.pick(&[0, 0x2000]);
                    vec![m.step_flags() | m.pick(&[0, 0x8000]) | acts, m.below(4)]
                });
                let mut actions = Table::default();
                for i in 0..8 {
                    let ends = self.pick(&[0, 0x8000_0000, 0x4000_0000]);
                    let ends = if i == 7 { 0x8000_0000 } else { ends };
                    let offset = i32::from(self.below(5)) - 2;
                    actions.long(ends | (offset as u32 & 0x3fff_ffff));
                }
                out.far_link(actions);
                let mut parts = Table::default();
                for _ in 0..self.count + 2 {
                    parts.word(self.below(4));
                }
                out.far_link(parts);
                let mut ligatures = Table::default();
                for _ in 0..10 {
                    ligatures.word(self.glyph());
                }
                out.far_link(ligatures);
                out
            }
            4 => self.some_values(2, |m| if m.chance(1, 9) { 0xffff } else { m.glyph() }),
            _ => {
                let mut out = self.machine(|m| {
                    let counts = if m.chance(1, 2) {
                        (m.below(3) << 5) | m.below(3)
                    } else {
                        0
                    };
                    let ways = m.below(16) << 10;
                    vec![m.step_flags() | ways | counts, m.maybe(4), m.maybe(4)]
                });
                let mut glyphs = Table::default();
                for _ in 0..8 {
                    glyphs.word(self.glyph());
                }
                out.far_link(glyphs);
                out
            }
        }
    }

    fn kerning(&mut self) -> Vec<u8> {
        let count = 1 + self.below(4);
        let mut out = Table::of(&[2, 0, 0, count]);
        for _ in 0..count {
            // Not format 2, which `read-fonts` 0.46 gets wrong.
            let format = self.pick(&[0, 1, 1, 4, 4, 6]);
            let body = self.kerning_table(format).finish();
            out.long(body.len() as u32 + if format == 6 { 0 } else { 12 });
            out.long(u32::from(format) | if self.chance(1, 5) { 0x4000_0000 } else { 0 });
            out.long(0);
            // The offsets of format 6 count from the header.
            out.bytes.extend(&body[if format == 6 { 12 } else { 0 }..]);
        }
        out.bytes
    }

    fn kerning_table(&mut self, format: u16) -> Table {
        match format {
            0 => {
                let pairs = self.pair_list();
                let mut out = Table::default();
                out.long(pairs.len() as u32);
                out.words(&[0; 6]);
                out.words(pairs.as_flattened());
                out
            }
            1 => {
                let mut out = self.machine(|m| {
                    let empties = if m.chance(1, 8) { 0x2000 } else { 0 };
                    vec![m.step_flags() | empties, m.maybe(6)]
                });
                let mut list = Table::default();
                for _ in 0..12 {
                    let last = u16::from(self.chance(1, 2));
                    list.word((self.length() as u16 & !1) | last);
                }
                list.word(1);
                out.far_link(list);
                out
            }
            4 => {
                let mut out = self.machine(|m| vec![m.step_flags(), m.maybe(4)]);
                let how = self.pick(&[1_u32, 1, 2]);
                out.long((how << 30) | 20);
                for _ in 0..if how == 1 { 8 } else { 16 } {
                    let word = if how == 1 {
                        self.below(3)
                    } else {
                        self.length() as u16
                    };
                    out.word(word);
                }
                out
            }
            _ => {
                let mut out = Table::of(&[0; 6]);
                out.long(0);
                out.words(&[3, 3]);
                for side in [3, 1] {
                    let classes = self.some_values(2, move |m| m.below(3) * side);
                    out.far_link(classes);
                }
                let mut list = Table::default();
                for _ in 0..9 {
                    list.signed(self.length());
                }
                out.far_link(list);
                out.long(0);
                out
            }
        }
    }

    fn anchors(&mut self) -> Table {
        let mut out = Table::of(&[0, 0]);
        let places = self.some_values(1, |m| m.below(6) * 12);
        out.far_link(places);
        let mut points = Table::default();
        for _ in 0..6 {
            points.long(2);
            for _ in 0..4 {
                points.signed(self.length());
            }
        }
        out.far_link(points);
        out
    }

    fn tracks(&mut self) -> Vec<u8> {
        let mut out = Table::of(&[1, 0, 0, 12, 0, 0]);
        // Two tracks for two sizes. The offsets count from the start of the table.
        out.words(&[2, 2, 0, 36]);
        for (track, at) in [(0xffff_u16, 44), (1, 48)] {
            out.words(&[track, 0, 256, at]);
        }
        for size in [9, 24] {
            out.words(&[size, 0]);
        }
        for _ in 0..4 {
            out.signed(self.length() / 4);
        }
        out.bytes
    }
}
