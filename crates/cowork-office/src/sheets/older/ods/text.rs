//! The texts of cells, notes, and shapes, with their looks and links.

use super::values::repeat;
use crate::sheets::xml::{Element, Node};

/// The characters that a cell can hold.
const MAX_TEXT: usize = 32_767;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Part {
    pub text: String,
    /// The name of its style.
    pub style: Option<String>,
    pub link: Option<String>,
}

#[derive(Debug, Default)]
pub struct Text {
    pub parts: Vec<Part>,
    /// Whether it was longer than a cell can hold.
    pub is_cut: bool,
    length: usize,
}

impl Text {
    pub fn plain(&self) -> String {
        self.parts.iter().map(|p| p.text.as_str()).collect()
    }

    pub fn has_looks(&self) -> bool {
        self.parts
            .iter()
            .any(|p| p.style.is_some() || p.link.is_some())
    }

    fn push(&mut self, text: &str, style: Option<&str>, link: Option<&str>) {
        let mut text = text;
        let room = MAX_TEXT.saturating_sub(self.length);
        let length = text.encode_utf16().count();
        if length > room {
            self.is_cut = true;
            let mut left = room;
            let end = text.char_indices().find(|(_, c)| {
                let fits = c.len_utf16() <= left;
                left = left.saturating_sub(c.len_utf16());
                !fits
            });
            text = &text[..end.map_or(text.len(), |e| e.0)];
        }
        if text.is_empty() {
            return;
        }
        self.length += length.min(room);
        if let Some(last) = self.parts.last_mut()
            && last.style.as_deref() == style
            && last.link.as_deref() == link
        {
            last.text.push_str(text);
            return;
        }
        self.parts.push(Part {
            text: text.to_owned(),
            style: style.map(str::to_owned),
            link: link.map(str::to_owned),
        });
    }

    fn ends_with_space(&self) -> bool {
        self.parts
            .last()
            .is_none_or(|p| p.text.ends_with([' ', '\n']))
    }

    /// A line break in the XML is only layout and reads as one space. Repeated spaces are kept:
    /// LibreOffice writes them as they are, not as `text:s`.
    fn push_raw(&mut self, plain: &str, style: Option<&str>, link: Option<&str>) {
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
        let mut rest = plain;
        while !rest.is_empty() {
            let starts_with_space = rest.starts_with(is_space);
            let end = rest.find(|c| is_space(c) != starts_with_space);
            let (run, tail) = rest.split_at(end.unwrap_or(rest.len()));
            rest = tail;
            if !starts_with_space || !run.contains(['\t', '\r', '\n']) {
                self.push(run, style, link);
            } else if !self.ends_with_space() {
                self.push(" ", style, link);
            }
        }
    }

    fn read_inside(&mut self, e: &Element, style: Option<&str>, link: Option<&str>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in &e.children {
            if self.is_cut {
                return;
            }
            let child = match node {
                Node::Text(raw) => {
                    self.push_raw(&crate::zip_guard::unescape_xml_str(raw), style, link);
                    continue;
                }
                Node::Element(child) => child,
                Node::Raw(_) => continue,
            };
            match child.name.as_str() {
                "text:s" => {
                    let count = repeat(child, "text:c") as usize;
                    self.push(&" ".repeat(count.min(MAX_TEXT)), style, link);
                }
                "text:tab" => self.push("\t", style, link),
                "text:line-break" => self.push("\n", style, link),
                // Notes and pictures carry text that is not in the cell.
                "office:annotation" | "text:ruby-text" | "text:note" => {}
                "text:span" => {
                    let own = child.attr("text:style-name");
                    self.read_inside(child, own.as_deref().or(style), link, depth + 1);
                }
                "text:a" => {
                    let own = child.attr("xlink:href").filter(|a| !a.is_empty());
                    self.read_inside(child, style, own.as_deref().or(link), depth + 1);
                }
                name if name.starts_with("draw:") => {}
                _ => self.read_inside(child, style, link, depth + 1),
            }
        }
    }

    /// Reads one paragraph into a text of its own.
    pub fn of_paragraph(e: &Element) -> Self {
        let mut text = Self::default();
        text.read_inside(e, None, None, 0);
        text
    }
}

/// The paragraphs of a cell or a note, one line each, or none when it has no text at all.
pub fn read(cell: &Element) -> Option<Text> {
    let mut text: Option<Text> = None;
    for paragraph in cell
        .elements()
        .filter(|e| matches!(e.name.as_str(), "text:p" | "text:h" | "text:list"))
    {
        let out = match &mut text {
            Some(text) => {
                let style = text.parts.last().and_then(|p| p.style.clone());
                text.push("\n", style.as_deref(), None);
                text
            }
            none => none.insert(Text::default()),
        };
        out.read_inside(paragraph, None, None, 0);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::xml::Document;

    #[test]
    fn texts_keep_their_lines_looks_and_links() {
        let cell = Document::parse(
            r##"<c><text:p>a<text:s text:c="2"/>b
  c</text:p><office:annotation><text:p>no</text:p></office:annotation><text:p><text:span text:style-name="T1">d</text:span> <text:a xlink:href="#S.A1">e</text:a></text:p></c>"##,
        );
        let text = read(&cell.unwrap().root).unwrap();
        assert_eq!(text.plain(), "a  b c\nd e");
        assert!(text.has_looks());
        assert_eq!(text.parts[1].style.as_deref(), Some("T1"));
        assert_eq!(text.parts[3].link.as_deref(), Some("#S.A1"));
        assert!(!text.is_cut);
        let long = format!("<c><text:p>{}</text:p></c>", "€".repeat(40_000));
        let text = read(&Document::parse(&long).unwrap().root).unwrap();
        assert!(text.is_cut);
        assert_eq!(text.plain().chars().count(), MAX_TEXT);
        assert!(read(&Element::new("c")).is_none());
    }
}
