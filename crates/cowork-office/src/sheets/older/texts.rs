//! Texts with several looks, and the list of texts that cells share.

use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

/// The texts that cells refer to by number.
#[derive(Default)]
pub struct Strings {
    text: String,
    count: usize,
}

impl Strings {
    pub fn add(&mut self, text: &str) {
        self.text.push_str("<si>");
        text_element("t".into(), text).write(&mut self.text);
        self.text.push_str("</si>");
        self.count += 1;
    }

    pub fn add_element(&mut self, item: &Element) {
        item.write(&mut self.text);
        self.count += 1;
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// The elements of all texts.
    pub fn into_text(self) -> String {
        self.text
    }
}

/// Text whose parts have their own looks, as an element with this name. Each part has the
/// properties of its font, and none when it looks like the cell.
pub fn rich_text(name: &str, parts: &[(String, Option<Element>)]) -> Element {
    let mut item = Element::new(name);
    for (text, look) in parts {
        let mut run = Element::new("r");
        if let Some(look) = look {
            run.push(look.clone());
        }
        run.push(text_element("t".into(), text));
        item.push(run);
    }
    item
}

/// Splits a text where its looks change. Each look counts from a place in the UTF-16 text on.
pub fn split_looks(
    text: &str,
    looks: impl IntoIterator<Item = (usize, Option<Element>)>,
) -> Vec<(String, Option<Element>)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parts = Vec::new();
    let mut from = 0;
    let mut look = None;
    let mut add = |from: usize, to: usize, look: Option<Element>| {
        if from < to {
            parts.push((String::from_utf16_lossy(&units[from..to]), look));
        }
    };
    for (at, next) in looks {
        let at = at.clamp(from, units.len());
        add(from, at, look.take());
        from = at;
        look = next;
    }
    add(from, units.len(), look);
    parts
}

/// How Japanese text is read aloud, which Excel can show above it. Each run has its place in
/// `sounds`, and the first character and the number of characters that it is for.
pub fn reading_aid(
    sounds: &str,
    runs: &[(usize, usize, usize)],
    font: usize,
    flags: u16,
) -> Option<Vec<Element>> {
    const KINDS: [&str; 4] = [
        "halfwidthKatakana",
        "fullwidthKatakana",
        "Hiragana",
        "noConversion",
    ];
    const PLACES: [&str; 4] = ["noControl", "left", "center", "distributed"];
    let units: Vec<u16> = sounds.encode_utf16().collect();
    if units.is_empty() || runs.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for (i, (from, start, length)) in runs.iter().enumerate() {
        let to = runs.get(i + 1).map_or(units.len(), |r| r.0);
        let text = String::from_utf16_lossy(units.get(*from..to)?);
        out.push(
            Element::new("rPh")
                .with("sb", start)
                .with("eb", start + length)
                .with_child(text_element("t".into(), &text)),
        );
    }
    out.push(
        Element::new("phoneticPr")
            .with("fontId", font)
            .with("type", KINDS[usize::from(flags & 3)])
            .with("alignment", PLACES[usize::from(flags >> 2 & 3)]),
    );
    Some(out)
}
