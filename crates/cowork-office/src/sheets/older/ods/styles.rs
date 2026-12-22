//! The styles of the file. A style builds on others, down to the default of its kind.

use std::collections::{HashMap, HashSet};

use super::formats::format_code;
use super::values::{points, share};
use crate::sheets::styles::hex;
use crate::sheets::xml::Element;

const MAX_STYLES: usize = 60_000;
const MAX_CHAIN: usize = 16;

pub const CELL: &str = "table-cell";
/// The style that all cells build on.
pub const DEFAULT: &str = "Default";

/// The properties that a style ends up with, by their full names.
#[derive(Debug, Clone, Default)]
pub struct Props(HashMap<String, String>);

impl Props {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn points(&self, name: &str) -> Option<f64> {
        points(self.get(name)?)
    }

    pub fn share(&self, name: &str) -> Option<f64> {
        share(self.get(name)?)
    }

    pub fn color(&self, name: &str) -> Option<[u8; 3]> {
        hex(self.get(name)?)
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        let value: f64 = self.get(name)?.trim().parse().ok()?;
        value.is_finite().then_some(value)
    }

    pub fn is(&self, name: &str, value: &str) -> bool {
        self.get(name) == Some(value)
    }

    fn set(&mut self, name: &str, value: String) {
        // One property for all sides stands for four.
        for short in ["fo:border", "fo:padding"] {
            if name == short {
                for side in ["left", "right", "top", "bottom"] {
                    self.0.insert(format!("{short}-{side}"), value.clone());
                }
                return;
            }
        }
        let other = match name {
            "style:font-name" => "fo:font-family",
            "fo:font-family" => "style:font-name",
            "fo:font-size" => {
                // A share of the size that it builds on.
                let own = share(&value).zip(self.points(name)).map(|(s, p)| s * p);
                if let Some(size) = own {
                    self.0.insert(name.to_owned(), format!("{size}pt"));
                    return;
                }
                ""
            }
            _ => "",
        };
        self.0.remove(other);
        self.0.insert(name.to_owned(), value);
    }

    /// Adds what a style sets itself.
    fn add(&mut self, style: &Element) {
        if let Some(code) = style.attr("style:data-style-name") {
            self.set("style:data-style-name", code);
        }
        for part in style.elements() {
            if !part.local().ends_with("-properties") {
                continue;
            }
            for (name, value) in part.attrs() {
                self.set(name, value);
            }
            // Marks of text and pictures behind it are elements of their own.
            if part
                .child("background-image")
                .and_then(|b| b.attr("xlink:href"))
                .is_some()
            {
                self.set("background-image", "yes".into());
            }
            for name in ["label-separator", "symbol-image"] {
                if let Some(inner) = part.child(name) {
                    self.set(name, inner.text());
                }
            }
        }
    }

    /// These properties with others on top.
    pub fn with(&self, over: &Self) -> Self {
        let mut out = self.clone();
        for (name, value) in &over.0 {
            out.set(name, value.clone());
        }
        out
    }
}

#[derive(Default)]
pub struct Styles {
    known: HashMap<(String, String), Element>,
    defaults: HashMap<String, Element>,
    /// The cell styles that people see the names of, in order.
    pub named: Vec<String>,
    is_named: HashSet<String>,
    /// The cell styles that change with what is in the cell.
    pub ruled: HashSet<String>,
    fonts: HashMap<String, String>,
    formats: HashMap<String, Element>,
    pub gradients: HashMap<String, Element>,
    pub dashes: HashSet<String>,
    pub masters: HashMap<String, Element>,
    pub layouts: HashMap<String, Element>,
}

impl Styles {
    /// Adds the styles of a part. The ones of a later part count more.
    pub fn add(&mut self, root: &Element) {
        for list in root.elements() {
            match list.local() {
                "font-face-decls" => self.add_fonts(list),
                "styles" => self.add_list(list, true),
                "automatic-styles" => self.add_list(list, false),
                "master-styles" => {
                    for master in list.all("master-page").take(MAX_STYLES) {
                        if let Some(name) = master.attr("style:name") {
                            self.masters.insert(name, master.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn add_fonts(&mut self, list: &Element) {
        for face in list.all("font-face").take(MAX_STYLES) {
            let family = face.attr("svg:font-family");
            if let Some((name, family)) = face.attr("style:name").zip(family) {
                self.fonts.insert(name, clean_family(&family));
            }
        }
    }

    pub fn add_list(&mut self, list: &Element, is_common: bool) {
        for e in list.elements() {
            let count = self.known.len() + self.formats.len() + self.layouts.len();
            if count > MAX_STYLES || self.gradients.len() + self.dashes.len() > MAX_STYLES {
                return;
            }
            let family = e.attr("style:family").unwrap_or_default();
            if e.local() == "default-style" {
                self.defaults.insert(family, e.clone());
                continue;
            }
            let name = e.attr("style:name").or_else(|| e.attr("draw:name"));
            let Some(name) = name else { continue };
            if e.name.starts_with("number:") {
                self.formats.insert(name, e.clone());
                continue;
            }
            match e.local() {
                "page-layout" => {
                    self.layouts.insert(name, e.clone());
                }
                "gradient" => {
                    self.gradients.insert(name, e.clone());
                }
                "stroke-dash" => {
                    self.dashes.insert(name);
                }
                "style" => {
                    if family == CELL && e.child("map").is_some() {
                        self.ruled.insert(name.clone());
                    }
                    if is_common && family == CELL && self.is_named.insert(name.clone()) {
                        self.named.push(name.clone());
                    }
                    self.known.insert((family, name), e.clone());
                }
                _ => {}
            }
        }
    }

    pub fn find(&self, family: &str, name: &str) -> Option<&Element> {
        self.known.get(&(family.to_owned(), name.to_owned()))
    }

    /// The style and those that it builds on, itself first.
    fn chain(&self, family: &str, name: &str) -> Vec<&Element> {
        let mut chain: Vec<&Element> = Vec::new();
        let mut next = Some(name.to_owned());
        while let Some(style) = next.and_then(|n| self.find(family, &n)) {
            if chain.len() >= MAX_CHAIN {
                break;
            }
            chain.push(style);
            next = style.attr("style:parent-style-name");
        }
        chain
    }

    /// Everything that a style sets, with what it builds on.
    pub fn props(&self, family: &str, name: &str) -> Props {
        let mut props = Props::default();
        if let Some(own) = self.defaults.get(family) {
            props.add(own);
        }
        for style in self.chain(family, name).into_iter().rev() {
            props.add(style);
        }
        props
    }

    /// What a style changes about a cell that has the default one.
    pub fn changes(&self, name: &str) -> Props {
        let mut props = Props::default();
        let chain = self.chain(CELL, name);
        let own = chain
            .into_iter()
            .take_while(|s| s.attr("style:name").as_deref() != Some(DEFAULT));
        for style in own.collect::<Vec<_>>().into_iter().rev() {
            props.add(style);
        }
        props
    }

    /// The first style in the chain that people see the name of.
    pub fn named_parent(&self, name: &str) -> Option<String> {
        let chain = self.chain(CELL, name);
        chain
            .into_iter()
            .filter_map(|s| s.attr("style:name"))
            .find(|n| self.is_named.contains(n))
    }

    pub fn font_name(&self, props: &Props) -> Option<String> {
        let own = props.get("style:font-name").map(|name| {
            let family = self.fonts.get(name).cloned();
            family.unwrap_or_else(|| name.to_owned())
        });
        own.or_else(|| props.get("fo:font-family").map(clean_family))
            .filter(|n| !n.is_empty())
    }

    /// The code of the number format that a style asks for.
    pub fn number_code(&self, name: &str) -> Option<String> {
        self.formats
            .get(name)
            .map(|format| format_code(format, &self.formats))
    }
}

/// The first of several fonts, without its quotes.
fn clean_family(raw: &str) -> String {
    let first = raw.split([',', ';']).next().unwrap_or_default();
    first.trim().trim_matches(['\'', '"']).to_owned()
}
