//! Text of older and other word processor formats: .doc, .rtf, and .odt.

use std::io::{Cursor, Read as _};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::zip_guard::{
    MAX_OOXML_TEXT_CHARS, decode_general_ref, decode_xml_text, open_bounded_zip, read_zip_text,
};

/// Largest stream read from a .doc file.
const MAX_STREAM: u64 = 200 * 1024 * 1024;

const OLE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

/// The text, when the file is one of these formats going by its contents.
pub fn text(bytes: &[u8]) -> Option<Result<String, String>> {
    if bytes.starts_with(OLE) {
        return Some(doc(bytes));
    }
    if bytes.starts_with(b"{\\rtf") {
        return Some(Ok(rtf(bytes)));
    }
    let mut zip = open_bounded_zip(bytes).ok()?;
    if zip.contains_part("word/document.xml") || !zip.contains_part("mimetype") {
        return None;
    }
    let kind = read_zip_text(&mut zip, "mimetype").ok()?;
    if !kind.contains("opendocument.text") {
        return None;
    }
    Some(read_zip_text(&mut zip, "content.xml").and_then(|xml| odt(&xml)))
}

/// Windows-1252, which these formats use for text that is not Unicode.
pub(super) fn ansi(byte: u8) -> char {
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

/// Trims lines and leaves at most one empty line between them.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut empty = 1;
    for line in text.lines() {
        let line = line.trim_end();
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

fn doc(bytes: &[u8]) -> Result<String, String> {
    const DAMAGED: &str = "The .doc file is damaged.";
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| DAMAGED)?;
    if file.is_stream("/EncryptedPackage") {
        return Err("The document has a password. Remove it in Word first.".into());
    }
    let mut stream = |name: &str| -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        file.open_stream(name)
            .and_then(|s| s.take(MAX_STREAM).read_to_end(&mut out))
            .map_err(|_| "This is not a Word document.".to_owned())?;
        Ok(out)
    };
    let main = stream("/WordDocument")?;
    let short = |data: &[u8], at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
    };
    let long = |data: &[u8], at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            data.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let flags = short(&main, 0x0a).ok_or(DAMAGED)?;
    if flags & 0x0100 != 0 {
        return Err("The document has a password. Remove it in Word first.".into());
    }
    if short(&main, 0) != Some(0xa5ec) || short(&main, 2).is_none_or(|version| version < 0x00c1) {
        return Err(
            "The document is from a version of Word before 97, which cannot be read.".into(),
        );
    }
    let table = stream(if flags & 0x0200 != 0 {
        "/1Table"
    } else {
        "/0Table"
    })?;
    let body = long(&main, 0x4c).ok_or(DAMAGED)? as usize;
    let start = long(&main, 0x01a2).ok_or(DAMAGED)? as usize;
    let length = long(&main, 0x01a6).ok_or(DAMAGED)? as usize;
    let clx = table
        .get(start..start.saturating_add(length).min(table.len()))
        .ok_or(DAMAGED)?;
    // Skips formatting to get to the list of text pieces.
    let mut at = 0;
    while clx.get(at) == Some(&1) {
        at += 3 + usize::from(short(clx, at + 1).ok_or(DAMAGED)?);
    }
    if clx.get(at) != Some(&2) {
        return Err(DAMAGED.into());
    }
    let pieces = clx.get(at + 5..).ok_or(DAMAGED)?;
    let size = (long(clx, at + 1).ok_or(DAMAGED)? as usize).min(pieces.len());
    let count = size.saturating_sub(4) / 12;
    let mut raw = String::new();
    let mut read = 0;
    for piece in 0..count {
        let from = long(pieces, piece * 4).ok_or(DAMAGED)? as usize;
        let to = long(pieces, piece * 4 + 4).ok_or(DAMAGED)? as usize;
        let place = long(pieces, (count + 1) * 4 + piece * 8 + 2).ok_or(DAMAGED)?;
        let chars = to.saturating_sub(from).min(body.saturating_sub(read));
        read += chars;
        let offset = (place & 0x3fff_ffff) as usize;
        let slice = |offset: usize, length: usize| {
            let end = offset.saturating_add(length).min(main.len());
            main.get(offset..end).unwrap_or_default()
        };
        if place & 0x4000_0000 != 0 {
            raw.extend(slice(offset / 2, chars).iter().map(|b| ansi(*b)));
        } else {
            let units = slice(offset, chars * 2)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c));
            raw.extend(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')));
        }
        if raw.len() > MAX_OOXML_TEXT_CHARS {
            return Err("The document has too much text.".into());
        }
    }
    let mut out = String::with_capacity(raw.len());
    // For each open field, whether its instructions are being skipped.
    let mut fields: Vec<bool> = Vec::new();
    let mut hidden = 0_usize;
    for c in raw.chars() {
        match c {
            '\u{13}' => {
                fields.push(true);
                hidden += 1;
            }
            '\u{14}' => {
                if let Some(code) = fields.last_mut().filter(|code| **code) {
                    *code = false;
                    hidden -= 1;
                }
            }
            '\u{15}' => hidden -= usize::from(fields.pop() == Some(true)),
            _ if hidden > 0 => {}
            '\r' | '\u{b}' | '\u{c}' => out.push('\n'),
            // A row ends with an extra cell mark.
            '\u{7}' if out.ends_with(" | ") => {
                out.truncate(out.len() - 3);
                out.push('\n');
            }
            '\u{7}' => out.push_str(" | "),
            '\u{1e}' => out.push('-'),
            '\t' => out.push('\t'),
            c if c < ' ' => {}
            c => out.push(c),
        }
    }
    Ok(tidy(&out))
}

fn rtf(bytes: &[u8]) -> String {
    #[derive(Clone, Copy)]
    struct State {
        skip: bool,
        /// Characters after a Unicode one that stand in for it.
        spare: usize,
    }
    const HIDDEN: &[&str] = &[
        "fonttbl",
        "colortbl",
        "stylesheet",
        "info",
        "pict",
        "object",
        "header",
        "headerl",
        "headerr",
        "headerf",
        "footer",
        "footerl",
        "footerr",
        "footerf",
        "listtable",
        "listoverridetable",
        "rsidtbl",
        "themedata",
        "fldinst",
        "filetbl",
        "revtbl",
    ];
    let mut out = String::new();
    let mut state = State {
        skip: false,
        spare: 1,
    };
    let mut stack: Vec<State> = Vec::new();
    let mut pending = 0;
    let mut high = None;
    let mut at = 0;
    while at < bytes.len() && out.len() < MAX_OOXML_TEXT_CHARS {
        let byte = bytes[at];
        at += 1;
        let mut emit = |c: char| {
            if pending > 0 {
                pending -= 1;
            } else if !state.skip {
                out.push(c);
            }
        };
        match byte {
            b'{' => {
                // Deeper than any real file; the rest reads as if it were not nested.
                if stack.len() < 10_000 {
                    stack.push(state);
                }
                pending = 0;
            }
            b'}' => {
                state = stack.pop().unwrap_or(state);
                pending = 0;
            }
            b'\r' | b'\n' => {}
            b'\\' => {
                let Some(&next) = bytes.get(at) else { break };
                if !next.is_ascii_alphabetic() {
                    at += 1;
                    match next {
                        b'\'' => {
                            let code = bytes
                                .get(at..at + 2)
                                .and_then(|h| std::str::from_utf8(h).ok())
                                .and_then(|h| u8::from_str_radix(h, 16).ok());
                            at += 2;
                            if let Some(code) = code {
                                emit(ansi(code));
                            }
                        }
                        b'*' => state.skip = true,
                        b'~' => emit('\u{a0}'),
                        b'_' => emit('-'),
                        b'\\' | b'{' | b'}' => emit(char::from(next)),
                        b'\r' | b'\n' => emit('\n'),
                        _ => {}
                    }
                    continue;
                }
                let start = at;
                while bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
                    at += 1;
                }
                let word = std::str::from_utf8(&bytes[start..at]).unwrap_or_default();
                let digits = at;
                if bytes.get(at) == Some(&b'-') {
                    at += 1;
                }
                while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                }
                let value = std::str::from_utf8(&bytes[digits..at])
                    .ok()
                    .and_then(|n| n.parse::<i64>().ok());
                if bytes.get(at) == Some(&b' ') {
                    at += 1;
                }
                match word {
                    "par" | "line" | "row" | "sect" | "page" => emit('\n'),
                    "tab" => emit('\t'),
                    "cell" => " | ".chars().for_each(emit),
                    "emdash" => emit('\u{2014}'),
                    "endash" => emit('\u{2013}'),
                    "lquote" => emit('\u{2018}'),
                    "rquote" => emit('\u{2019}'),
                    "ldblquote" => emit('\u{201c}'),
                    "rdblquote" => emit('\u{201d}'),
                    "bullet" => emit('\u{2022}'),
                    "u" => {
                        // Stored as a signed 16-bit number; two make up a character beyond that.
                        let unit = value.unwrap_or(0) as u16;
                        let c = match (high.take(), unit) {
                            (_, 0xd800..=0xdbff) => {
                                high = Some(unit);
                                None
                            }
                            (Some(first), 0xdc00..=0xdfff) => char::decode_utf16([first, unit])
                                .next()
                                .and_then(Result::ok),
                            _ => char::from_u32(u32::from(unit)),
                        };
                        if let Some(c) = c.filter(|_| !state.skip) {
                            out.push(c);
                        }
                        pending = state.spare;
                    }
                    "uc" => state.spare = value.unwrap_or(1).clamp(0, 16) as usize,
                    "bin" => at = at.saturating_add(value.unwrap_or(0).max(0) as usize),
                    _ if HIDDEN.contains(&word) => state.skip = true,
                    _ => {}
                }
            }
            _ => emit(ansi(byte)),
        }
    }
    tidy(&out)
}

fn odt(source: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(source);
    let mut out = String::new();
    let mut lists = 0_usize;
    let mut cells = 0_usize;
    let mut skip = 0_usize;
    let mut in_text = 0_usize;
    let attribute = |tag: &BytesStart, name: &str| -> Option<usize> {
        let value = tag
            .attributes()
            .flatten()
            .find(|a| a.key.local_name().as_ref() == name)?;
        value.value.parse().ok()
    };
    loop {
        let event = reader
            .read_event()
            .map_err(|_| "The .odt file is damaged.".to_owned())?;
        match &event {
            Event::Start(tag) | Event::Empty(tag) => {
                let empty = matches!(event, Event::Empty(_));
                let name = tag.local_name();
                let hidden = matches!(name.as_ref(), "annotation" | "tracked-changes" | "script");
                if skip > 0 || hidden {
                    skip += usize::from(!empty);
                    continue;
                }
                match name.as_ref() {
                    "p" | "h" if !empty => {
                        in_text += 1;
                        if name.as_ref() == "h" {
                            let level = attribute(tag, "outline-level").unwrap_or(1).clamp(1, 6);
                            out.push_str(&"#".repeat(level));
                            out.push(' ');
                        } else if lists > 0 && cells == 0 && (out.is_empty() || out.ends_with('\n'))
                        {
                            out.push_str(&"  ".repeat(lists.min(9) - 1));
                            out.push_str("- ");
                        }
                    }
                    "list" if !empty => lists += 1,
                    "table-cell" if !empty => cells += 1,
                    "s" => {
                        let spaces = attribute(tag, "c").unwrap_or(1).min(1000);
                        out.push_str(&" ".repeat(spaces));
                    }
                    "tab" => out.push('\t'),
                    "line-break" => out.push('\n'),
                    _ => {}
                }
            }
            Event::End(tag) => {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                match tag.local_name().as_ref() {
                    "p" | "h" => {
                        in_text = in_text.saturating_sub(1);
                        // Paragraphs in a cell share its line.
                        out.push(if cells > 0 { ' ' } else { '\n' });
                    }
                    "list" => lists = lists.saturating_sub(1),
                    "table-cell" => {
                        cells = cells.saturating_sub(1);
                        out.push_str("| ");
                    }
                    "table-row" => out.push('\n'),
                    _ => {}
                }
            }
            Event::Text(text) if skip == 0 && in_text > 0 => out.push_str(&decode_xml_text(text)),
            Event::GeneralRef(entity) if skip == 0 && in_text > 0 => {
                out.push_str(&decode_general_ref(entity));
            }
            Event::Eof => break,
            _ => {}
        }
        if out.len() > MAX_OOXML_TEXT_CHARS {
            return Err("The document has too much text.".into());
        }
    }
    Ok(tidy(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_text_reads_as_plain_lines() {
        let source = br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}{\*\generator x;}\pard Caf\'e9 \b bold\b0\par {\header no}\u8364?5 \emdash \u-10179?\u-8704?\par a\cell b\cell\row}";
        assert_eq!(
            rtf(source),
            "Caf\u{e9} bold\n\u{20ac}5 \u{2014}\u{1f600}\na | b |\n"
        );
    }

    #[test]
    fn open_document_text_keeps_headings_lists_and_cells() {
        let source = r#"<o:t xmlns:t="t"><t:h t:outline-level="2">Head &amp; more</t:h><t:p>a<t:s t:c="2"/>b<t:annotation><t:p>note</t:p></t:annotation></t:p><t:list><t:list-item><t:p>one</t:p></t:list-item></t:list><t:table-row><t:table-cell><t:p>x</t:p></t:table-cell><t:table-cell><t:p>y</t:p></t:table-cell></t:table-row></o:t>"#;
        assert_eq!(
            odt(source).unwrap(),
            "## Head & more\na  b\n- one\nx | y |\n"
        );
    }

    #[test]
    fn damaged_files_give_an_error() {
        assert!(text(OLE).unwrap().is_err());
        assert!(text(b"PK\x03\x04").is_none());
        assert_eq!(rtf(b"{\\rtf1 \\'"), "\n");
    }
}
