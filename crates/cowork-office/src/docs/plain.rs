//! Text of older and other word processor formats: .doc, .rtf, and .odt.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::zip_guard::{
    MAX_OOXML_TEXT_CHARS, decode_general_ref, decode_xml_text, open_bounded_zip, read_zip_text,
};

/// The text, when the file is one of these formats going by its contents.
pub fn text(bytes: &[u8]) -> Option<Result<String, String>> {
    if super::doc::is_doc(bytes) {
        return Some(super::doc::plain_text(bytes).map(|text| tidy(&text)));
    }
    if super::rtf::is_rtf(bytes) {
        let text = super::rtf::plain_text(bytes, MAX_OOXML_TEXT_CHARS);
        return Some(Ok(tidy(&text)));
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
            text(source).unwrap().unwrap(),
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
        assert!(text(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1").unwrap().is_err());
        assert!(text(b"PK\x03\x04").is_none());
        assert_eq!(text(b"{\\rtf1 \\'").unwrap().unwrap(), "\n");
    }
}
