//! What a workbook says about itself: its title and similar texts, and properties that people add.
//!
//! Who wrote it is not read.

use super::model::Value;
use super::package::Package;
use super::xml::Element;

pub const CORE: &str = "core-properties";
pub const CUSTOM: &str = "custom-properties";
const MAX_CUSTOM: usize = 1_000;
const MAX_CHARS: usize = 32_767;

/// The texts by their name in operations, and their element in the file.
pub const TEXTS: [(&str, &str); 5] = [
    ("title", "dc:title"),
    ("subject", "dc:subject"),
    ("keywords", "cp:keywords"),
    ("comments", "dc:description"),
    ("category", "cp:category"),
];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Properties {
    /// In the order of `TEXTS`.
    pub texts: [String; 5],
    pub custom: Vec<(String, Value)>,
}

/// The value of a property that people added.
fn read_value(e: &Element) -> Value {
    let text = e.text();
    match e.local() {
        "i1" | "i2" | "i4" | "i8" | "int" | "ui1" | "ui2" | "ui4" | "ui8" | "uint" | "r4"
        | "r8" | "decimal" => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or_else(|| Value::text(&text), Value::Number),
        "bool" => Value::Bool(matches!(text.trim(), "true" | "1")),
        "empty" | "null" => Value::Empty,
        _ => Value::text(&text),
    }
}

pub fn read_properties(package: &mut Package<'_>) -> Result<Properties, String> {
    let mut properties = Properties::default();
    for link in package.relationships("")? {
        if link.external || !matches!(link.kind.as_str(), CORE | CUSTOM) {
            continue;
        }
        // A workbook can be used without them.
        let Ok(Some(doc)) = package.document(&link.target) else {
            continue;
        };
        if link.kind == CORE {
            for ((_, name), text) in TEXTS.iter().zip(&mut properties.texts) {
                let e = doc.root.child(super::xml::local(name));
                *text = e.map(Element::text).unwrap_or_default();
                if text.chars().count() > MAX_CHARS {
                    *text = text.chars().take(MAX_CHARS).collect();
                }
            }
            continue;
        }
        let list = doc.root.all("property").take(MAX_CUSTOM);
        properties.custom = list
            .filter_map(|e| Some((e.attr("name")?, read_value(e.elements().next()?))))
            .collect();
    }
    Ok(properties)
}
