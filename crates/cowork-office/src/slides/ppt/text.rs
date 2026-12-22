//! Text with its paragraphs, runs, fields, and links.

use std::fmt::Write as _;
use std::ops::Range;

use super::links::Click;
use super::record::Record;
use super::style::{
    Char, Fonts, Level, Levels, Para, Reader, Ruler, ThemeFont, char_xml, para_xml, read_ruler,
};
use crate::slides::xml::escape;

const HEADER: u16 = 3999;
const CHARS: u16 = 4000;
const STYLE: u16 = 4001;
const RULER: u16 = 4006;
const BYTES: u16 = 4008;
pub const NEWER_STYLE: u16 = 4012;
const LINK_RANGE: u16 = 4063;
pub const INTERACTION: u16 = 4082;
const SLIDE_NUMBER: u16 = 4056;
const DATE: u16 = 4087;
const FIXED_DATE: u16 = 4088;
const HEADER_FIELD: u16 = 4089;
const FOOTER_FIELD: u16 = 4090;
const RTF_DATE: u16 = 4117;

const MAX_UNITS: usize = 2_000_000;
const MAX_MARKS: usize = 20_000;

/// Something that stands for one character of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    SlideNumber,
    /// Today's date, in one of thirteen formats.
    Date(u8),
    /// The date text of the header and footer settings.
    FixedDate,
    Header,
    Footer,
}

/// One text as it is stored.
#[derive(Debug, Clone, Default)]
pub struct Body<'a> {
    /// Which of the master's text styles it has.
    pub kind: u16,
    pub units: Vec<u16>,
    style: Option<Record<'a>>,
    ruler: Option<Record<'a>>,
    pub newer: Option<Record<'a>>,
    fields: Vec<(usize, Field)>,
    links: Vec<(Range<usize>, Click)>,
}

pub const OTHER: u16 = 4;

/// Splits a list of records into the texts they describe.
pub fn bodies<'a>(records: impl Iterator<Item = Record<'a>>) -> Vec<Body<'a>> {
    let mut out: Vec<Body<'a>> = Vec::new();
    let mut click = None;
    for record in records {
        if record.kind == HEADER {
            out.push(Body {
                kind: record.u32(0).unwrap_or(4).min(8) as u16,
                ..Body::default()
            });
            continue;
        }
        if out.is_empty() && matches!(record.kind, CHARS | BYTES) {
            out.push(Body {
                kind: OTHER,
                ..Body::default()
            });
        }
        let Some(body) = out.last_mut() else { continue };
        let mut field = |field: Field| {
            if body.fields.len() < MAX_MARKS {
                let at = record.u32(0).unwrap_or(u32::MAX) as usize;
                body.fields.push((at, field));
            }
        };
        match record.kind {
            CHARS => {
                let (pairs, _) = record.data.as_chunks::<2>();
                let units = pairs.iter().map(|p| u16::from_le_bytes(*p));
                body.units = units.take(MAX_UNITS).collect();
            }
            BYTES => {
                let units = record.data.iter().map(|b| u16::from(*b));
                body.units = units.take(MAX_UNITS).collect();
            }
            STYLE => body.style = Some(record),
            RULER => body.ruler = Some(record),
            SLIDE_NUMBER => field(Field::SlideNumber),
            DATE => field(Field::Date(record.u8(4).unwrap_or(0))),
            RTF_DATE => field(Field::Date(0)),
            FIXED_DATE => field(Field::FixedDate),
            HEADER_FIELD => field(Field::Header),
            FOOTER_FIELD => field(Field::Footer),
            // What the pointer does over text is not kept. The click is.
            INTERACTION => click = Click::read(record).filter(|_| record.instance == 0),
            LINK_RANGE => {
                if let (Some(click), Some(from), Some(to)) =
                    (click.take(), record.u32(0), record.u32(4))
                    && from < to
                    && body.links.len() < MAX_MARKS
                {
                    body.links.push((from as usize..to as usize, click));
                }
            }
            _ => {}
        }
    }
    out
}

struct ParaRun {
    end: usize,
    level: usize,
    para: Para,
}

struct CharRun {
    end: usize,
    char: Char,
    /// The low part of the number of its newer settings.
    tag: usize,
    newer: Option<usize>,
}

/// Neighbouring runs with the same tag share one item of the newer list. Items whose number does
/// not fit the tag are skipped.
fn number_runs(runs: &mut [CharRun], items: usize) {
    let mut next = 0;
    let mut last = None;
    for run in runs {
        if last.is_none_or(|(tag, _)| tag != run.tag) {
            let item = (next..items).take(16).find(|i| i % 16 == run.tag);
            next = item.map_or(next, |i| i + 1);
            last = Some((run.tag, item));
        }
        run.newer = last.and_then(|(_, item)| item);
    }
}

/// The text of fields that come from the header and footer settings.
#[derive(Debug, Clone, Default)]
pub struct FieldText {
    pub date: String,
    /// The format of the date when it is always today's.
    pub today: Option<u8>,
    pub header: String,
    pub footer: String,
    /// The number of the slide. Masters have none.
    pub number: Option<usize>,
}

pub struct Context<'c> {
    /// The settings in force, with the text box's own margins.
    pub levels: &'c Levels,
    pub fonts: &'c Fonts,
    pub fields: &'c FieldText,
    pub pictures: &'c dyn Fn(u16) -> Option<String>,
    pub link: &'c dyn Fn(&Click) -> Option<String>,
}

impl<'a> Body<'a> {
    pub fn is_blank(&self) -> bool {
        self.units.iter().all(|u| matches!(u, 0x0d | 0x0b | 0x20))
    }

    pub fn ruler(&self) -> Option<Ruler> {
        self.ruler.map(read_ruler)
    }

    fn runs(&self) -> (Vec<ParaRun>, Vec<CharRun>) {
        let (mut paras, mut chars) = (Vec::new(), Vec::new());
        let total = self.units.len() + 1;
        if let Some(style) = self.style {
            let mut reader = Reader::new(style.data);
            let mut read = || {
                let mut end = 0;
                while end < total {
                    end += (reader.u32()? as usize).min(total);
                    let level = usize::from(reader.u16()?).min(super::style::LEVELS - 1);
                    let para = reader.para()?;
                    paras.push(ParaRun { end, level, para });
                }
                end = 0;
                while end < total {
                    end += (reader.u32()? as usize).min(total);
                    let (char, tag) = reader.char()?;
                    chars.push(CharRun {
                        end,
                        char,
                        tag,
                        newer: None,
                    });
                }
                Some(())
            };
            // Runs before a damaged place still count.
            let _ = read();
        }
        paras.push(ParaRun {
            end: usize::MAX,
            level: 0,
            para: Para::default(),
        });
        chars.push(CharRun {
            end: usize::MAX,
            char: Char::default(),
            tag: 0,
            newer: None,
        });
        (paras, chars)
    }

    /// Where each paragraph is, without the mark at its end, and its level.
    pub fn paragraphs(&self) -> Vec<(Range<usize>, usize)> {
        let (runs, _) = self.runs();
        let mut run = 0;
        let mut start = 0;
        let texts = self.units.split(|u| *u == 0x0d);
        texts
            .map(|text| {
                while runs[run].end <= start {
                    run += 1;
                }
                let place = start..start + text.len();
                start = place.end + 1;
                (place, runs[run].level)
            })
            .collect()
    }

    /// The settings of the first character and its paragraph.
    pub fn first_look(&self) -> Level {
        let (mut paras, mut chars) = self.runs();
        Level {
            para: paras.swap_remove(0).para,
            char: chars.swap_remove(0).char,
        }
    }

    /// Numbering that later versions added.
    fn newer_paras(&self) -> Vec<Para> {
        let Some(record) = self.newer else {
            return Vec::new();
        };
        let mut reader = Reader::new(record.data);
        let mut out = Vec::new();
        let mut read = || {
            while reader.at < record.data.len() {
                let para = reader.newer_para()?;
                out.push(para);
                reader.skip_newer_char()?;
                let mask = reader.u32()?;
                for bit in [0, 1, 2, 6] {
                    if mask >> bit & 1 != 0 {
                        reader.u16()?;
                    }
                }
                if mask >> 5 & 1 != 0 {
                    reader.u32()?;
                }
                if mask >> 9 & 1 != 0 {
                    let count = reader.u32()?.min(1_000);
                    for _ in 0..count {
                        reader.u32()?;
                    }
                }
            }
            Some(())
        };
        let _ = read();
        out
    }

    /// Where runs, fields, links, and paragraphs begin and end.
    fn cuts(&self, chars: &[CharRun]) -> Vec<usize> {
        let end = self.units.len();
        let mut cuts = vec![0, end];
        cuts.extend(chars.iter().map(|r| r.end));
        cuts.extend(self.fields.iter().flat_map(|(at, _)| [*at, at + 1]));
        cuts.extend(self.links.iter().flat_map(|(r, _)| [r.start, r.end]));
        for (i, unit) in self.units.iter().enumerate() {
            if matches!(unit, 0x0b | 0x0d) {
                cuts.extend([i, i + 1]);
            }
        }
        cuts.retain(|c| *c <= end);
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    /// The paragraphs as XML. `spend` counts the pieces and says when there are too many.
    pub fn to_xml(&self, ctx: &Context<'_>, spend: &dyn Fn(usize) -> bool) -> String {
        let (paras, mut chars) = self.runs();
        let newer = self.newer_paras();
        number_runs(&mut chars, newer.len());
        let mut fields = self.fields.clone();
        fields.sort_by_key(|(at, _)| *at);
        let mut links = self.links.clone();
        links.sort_by_key(|(range, _)| range.start);
        let (mut para_at, mut char_at, mut field_at, mut link_at) = (0, 0, 0, 0);

        let mut out = String::new();
        let mut start = true;
        let mut level = 0;
        let cuts = self.cuts(&chars);
        let ends = cuts.windows(2).map(|w| w[0]..w[1]);
        // The end of the text closes the last paragraph.
        let last = self.units.len();
        for piece in ends.chain(std::iter::once(last..last)) {
            let at = piece.start;
            while paras[para_at].end <= at {
                para_at += 1;
            }
            while chars[char_at].end <= at {
                char_at += 1;
            }
            while fields.get(field_at).is_some_and(|f| f.0 < at) {
                field_at += 1;
            }
            while links.get(link_at).is_some_and(|l| l.0.end <= at) {
                link_at += 1;
            }
            let run = &chars[char_at];
            if start {
                if !spend(1) {
                    return out;
                }
                start = false;
                let para = &paras[para_at];
                level = para.level;
                let base = &ctx.levels[level].para;
                let mut set = para.para.clone();
                if let Some(more) = run.newer.and_then(|i| newer.get(i)) {
                    set.apply(more);
                }
                let set = set.beyond(base);
                let mut all = base.clone();
                all.apply(&set);
                out.push_str("<a:p>");
                let xml = para_xml("pPr", Some(level), &set, &all, ctx.fonts, ctx.pictures, "");
                out.push_str(&xml);
            }
            let set = run.char.beyond(&ctx.levels[level].char);
            let props =
                |tag, link: &str| char_xml(tag, &set, ctx.fonts, ThemeFont::default(), link);
            if piece.is_empty() || self.units[at] == 0x0d {
                out.push_str(&props("endParaRPr", ""));
                out.push_str("</a:p>");
                start = true;
                continue;
            }
            if !spend(1 + piece.len() / 64) {
                break;
            }
            if self.units[at] == 0x0b {
                let _ = write!(out, "<a:br>{}</a:br>", props("rPr", ""));
                continue;
            }
            let link = links
                .get(link_at)
                .filter(|(range, _)| range.contains(&at))
                .and_then(|(_, click)| (ctx.link)(click))
                .unwrap_or_default();
            let props = props("rPr", &link);
            let field = fields.get(field_at).filter(|f| f.0 == at).map(|f| f.1);
            // A date that follows the calendar is a field however the text refers to it.
            let field = match (field, ctx.fields.today) {
                (Some(Field::FixedDate), Some(format)) => Some(Field::Date(format)),
                _ => field,
            };
            let text = match field {
                Some(Field::SlideNumber) => {
                    let number = ctx.fields.number;
                    let text = number.map_or_else(|| "‹#›".into(), |n| n.to_string());
                    out.push_str(&field_xml("slidenum", &props, &text));
                    continue;
                }
                Some(Field::Date(format)) => {
                    let kind = format!("datetime{}", format.min(12) + 1);
                    out.push_str(&field_xml(&kind, &props, &today()));
                    continue;
                }
                Some(Field::FixedDate) => ctx.fields.date.clone(),
                Some(Field::Header) => ctx.fields.header.clone(),
                Some(Field::Footer) => ctx.fields.footer.clone(),
                None => String::from_utf16_lossy(&self.units[piece]),
            };
            if !text.is_empty() {
                out.push_str(&run_xml(&props, &text));
            }
        }
        if !start {
            out.push_str("</a:p>");
        }
        out
    }
}

pub fn run_xml(props: &str, text: &str) -> String {
    format!("<a:r>{props}<a:t>{}</a:t></a:r>", escape(text))
}

pub fn field_xml(kind: &str, props: &str, text: &str) -> String {
    format!(
        r#"<a:fld id="{{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}}" type="{kind}">{props}<a:t>{}</a:t></a:fld>"#,
        escape(text)
    )
}

/// What a date field shows until something updates it.
pub fn today() -> String {
    chrono::Local::now().format("%-m/%-d/%Y").to_string()
}

/// The first text of a shape's own text box.
pub fn own_body(text_box: Record<'_>) -> Option<Body<'_>> {
    bodies(text_box.children()).into_iter().next()
}

/// Which of the slide's outline texts a text box shows.
pub fn outline_index(text_box: Record<'_>) -> Option<usize> {
    let link = text_box.children().find(|r| r.kind == 3998)?;
    Some(link.u32(0)? as usize)
}
