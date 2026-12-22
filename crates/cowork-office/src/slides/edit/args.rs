//! Reading an operation's fields, with messages that say how to fix a mistake.

use std::cell::RefCell;

use serde_json::{Map, Value};

use crate::render::Color;
use crate::slides::theme::named_color;
use crate::slides::xml::Element;

/// Largest position or size, in points. PowerPoint's own limit for slides is 4032.
const MAX_LENGTH: f64 = 20_000.0;

pub struct Args<'a> {
    map: &'a Map<String, Value>,
    used: RefCell<Vec<String>>,
}

impl<'a> Args<'a> {
    pub fn new(map: &'a Map<String, Value>) -> Self {
        Self {
            map,
            used: RefCell::default(),
        }
    }

    pub fn of(value: &'a Value, what: &str) -> Result<Self, String> {
        value
            .as_object()
            .map(Self::new)
            .ok_or_else(|| format!("{what} must be an object."))
    }

    /// Marks a field as known without reading it.
    pub fn skip(&self, key: &str) {
        self.used.borrow_mut().push(key.to_owned());
    }

    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.skip(key);
        self.map.get(key).filter(|v| !v.is_null())
    }

    pub fn need(&self, key: &str) -> Result<&'a Value, String> {
        self.get(key).ok_or_else(|| format!("'{key}' is required."))
    }

    pub fn text(&self, key: &str) -> Result<Option<&'a str>, String> {
        self.get(key)
            .map(|v| v.as_str().ok_or_else(|| format!("'{key}' must be text.")))
            .transpose()
    }

    pub fn need_text(&self, key: &str) -> Result<&'a str, String> {
        self.text(key)?
            .ok_or_else(|| format!("'{key}' is required."))
    }

    pub fn flag(&self, key: &str) -> Result<Option<bool>, String> {
        self.get(key)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| format!("'{key}' must be true or false."))
            })
            .transpose()
    }

    pub fn number(&self, key: &str) -> Result<Option<f32>, String> {
        self.get(key)
            .map(|v| {
                v.as_f64()
                    .filter(|n| n.is_finite() && n.abs() <= MAX_LENGTH)
                    .map(|n| n as f32)
                    .ok_or_else(|| format!("'{key}' must be a number up to {MAX_LENGTH}."))
            })
            .transpose()
    }

    /// A number that cannot be negative.
    pub fn size(&self, key: &str) -> Result<Option<f32>, String> {
        let value = self.number(key)?;
        if value.is_some_and(|v| v < 0.0) {
            return Err(format!("'{key}' cannot be negative."));
        }
        Ok(value)
    }

    pub fn count(&self, key: &str) -> Result<Option<usize>, String> {
        self.get(key)
            .map(|v| {
                v.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| format!("'{key}' must be a whole number."))
            })
            .transpose()
    }

    pub fn list(&self, key: &str) -> Result<Option<&'a Vec<Value>>, String> {
        self.get(key)
            .map(|v| {
                v.as_array()
                    .ok_or_else(|| format!("'{key}' must be a list."))
            })
            .transpose()
    }

    pub fn color(&self, key: &str) -> Result<Option<Element>, String> {
        self.text(key)?
            .map(|text| color_element(text).map_err(|e| format!("'{key}': {e}")))
            .transpose()
    }

    /// One of a fixed set of words.
    pub fn choice(&self, key: &str, words: &[&str]) -> Result<Option<&'a str>, String> {
        let Some(text) = self.text(key)? else {
            return Ok(None);
        };
        if words.contains(&text) {
            Ok(Some(text))
        } else {
            Err(format!("'{key}' must be one of: {}.", words.join(", ")))
        }
    }

    /// Fails when the caller passed a field nothing read.
    pub fn finish(self) -> Result<(), String> {
        let used = self.used.into_inner();
        let unknown: Vec<&str> = self
            .map
            .keys()
            .map(String::as_str)
            .filter(|key| !used.iter().any(|u| u == key))
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let mut known: Vec<&str> = used.iter().map(String::as_str).collect();
        known.retain(|key| *key != "op");
        known.sort_unstable();
        known.dedup();
        Err(format!(
            "Unknown field{} {}. The fields here are: {}.",
            if unknown.len() == 1 { "" } else { "s" },
            unknown.join(", "),
            known.join(", ")
        ))
    }
}

/// Theme color names people and models use, with the names the file uses.
const THEME_COLORS: [(&str, &str); 18] = [
    ("text1", "tx1"),
    ("text2", "tx2"),
    ("background1", "bg1"),
    ("background2", "bg2"),
    ("tx1", "tx1"),
    ("tx2", "tx2"),
    ("bg1", "bg1"),
    ("bg2", "bg2"),
    ("accent1", "accent1"),
    ("accent2", "accent2"),
    ("accent3", "accent3"),
    ("accent4", "accent4"),
    ("accent5", "accent5"),
    ("accent6", "accent6"),
    ("hyperlink", "hlink"),
    ("hlink", "hlink"),
    ("followed_hyperlink", "folHlink"),
    ("folHlink", "folHlink"),
];

/// How colors can be written, for messages.
pub fn color_names() -> &'static str {
    "#RRGGBB, a theme color (text1, text2, background1, background2, accent1 to accent6), or a theme color with a shade such as 'accent1 lighter 40%' or 'accent2 darker 25%'"
}

/// A color as the file writes it.
pub fn color_element(text: &str) -> Result<Element, String> {
    let wrong = || format!("'{text}' is not a color. Use {}.", color_names());
    let mut words = text.split_whitespace();
    let name = words.next().ok_or_else(wrong)?;
    let base = THEME_COLORS.iter().find(|(word, _)| *word == name);
    let mut color = match base {
        Some((_, own)) => Element::new("a:schemeClr").with(&[("val", own)]),
        None => {
            let rgb = Color::from_hex(name.trim_start_matches('#'))
                .or_else(|| named_color(name))
                .ok_or_else(wrong)?;
            let hex = format!("{:02X}{:02X}{:02X}", rgb.r, rgb.g, rgb.b);
            Element::new("a:srgbClr").with(&[("val", &hex)])
        }
    };
    if let Some(way) = words.next() {
        let share: f32 = words
            .next()
            .and_then(|share| share.trim_end_matches('%').parse().ok())
            .filter(|share| (0.0..=100.0).contains(share))
            .ok_or_else(wrong)?;
        let share = (share * 1000.0).round() as u32;
        let modify = (100_000 - share).to_string();
        color.push(Element::new("a:lumMod").with(&[("val", &modify)]));
        match way {
            "lighter" => {
                color.push(Element::new("a:lumOff").with(&[("val", &share.to_string())]));
            }
            "darker" => {}
            _ => return Err(wrong()),
        }
    }
    if words.next().is_some() {
        return Err(wrong());
    }
    Ok(color)
}
