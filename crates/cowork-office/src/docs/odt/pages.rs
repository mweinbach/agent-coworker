//! Page styles, and which part of the text is on pages of which style.

use std::collections::{HashMap, HashSet};

use roxmltree::NodeId;

use super::super::wml::Section;
use super::styles::{Scope, Styles};
use super::values::{
    Node, attr, border, border_space, child, count, elements, number_format, twips,
};

const MAX_MASTERS: usize = 500;
const MAX_DEPTH: usize = 60;
/// Stands in for the width of the text where it is not known yet.
const ROOM: i64 = 9000;
/// The line that a header without a height has at least.
const LINE: i32 = 280;

/// Headers and footers have variants for these pages.
pub const PAGES: [(&str, &str); 3] = [("", "default"), ("-left", "even"), ("-first", "first")];

/// A page style.
pub struct Master<'a> {
    name: &'a str,
    next: Option<&'a str>,
    page: Section,
    is_mirrored: bool,
    /// The headers and footers, for each of [`PAGES`].
    pub nodes: [[Option<Node<'a>>; 3]; 2],
    /// Their places in the list of the new document.
    pub bands: [[Option<usize>; 3]; 2],
}

#[derive(Default)]
pub struct Masters<'a> {
    pub all: Vec<Master<'a>>,
    /// The place of a header or footer without text.
    pub empty: [Option<usize>; 2],
}

/// The columns of a stretch of text.
#[derive(Debug, Clone, PartialEq)]
struct Columns {
    count: u16,
    gap: i32,
    has_line: bool,
    uneven: Vec<(i32, i32)>,
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            count: 1,
            gap: 720,
            has_line: false,
            uneven: Vec::new(),
        }
    }
}

impl Columns {
    /// Reads the columns inside the properties of a page or section.
    fn read(properties: Node<'_>, width: i32) -> Self {
        let Some(node) = child(properties, "columns") else {
            return Self::default();
        };
        let count = count(node, "column-count", 45);
        let of = |node: Node<'_>, name: &str| attr(node, name).and_then(twips).unwrap_or(0);
        let parts: Vec<_> = elements(node)
            .filter(|n| n.tag_name().name() == "column")
            .take(count)
            .collect();
        let share = |n: &Node<'_>| {
            let share =
                attr(*n, "rel-width").and_then(|w| w.trim_end_matches('*').parse::<u32>().ok());
            f64::from(share.unwrap_or(1))
        };
        let whole: f64 = parts.iter().map(share).sum();
        let mut uneven = Vec::new();
        if parts.len() == count && whole > 0.0 {
            for (index, part) in parts.iter().enumerate() {
                let room = f64::from(width) * share(part) / whole;
                let (before, after) = (of(*part, "start-indent"), of(*part, "end-indent"));
                let next = parts.get(index + 1).map_or(0, |n| of(*n, "start-indent"));
                uneven.push(((room as i32 - before - after).max(1), after + next));
            }
        }
        // Rounding makes a difference of a few twentieths of a point.
        let same = uneven.iter().all(|c| (c.0 - uneven[0].0).abs() < 30);
        let gap = attr(node, "column-gap").and_then(twips);
        let gap = gap.or_else(|| uneven.first().map(|c| c.1)).unwrap_or(0);
        Self {
            count: count as u16,
            gap,
            has_line: child(node, "column-sep").is_some(),
            uneven: if same { Vec::new() } else { uneven },
        }
    }

    fn apply(&self, page: &mut Section) {
        page.columns = self.count;
        page.column_gap = self.gap;
        page.column_line = self.has_line;
        page.uneven.clone_from(&self.uneven);
    }
}

/// The size, margins, and so on of a page style.
fn page(layout: Node<'_>) -> Section {
    let mut out = Section::default();
    let Some(node) = child(layout, "page-layout-properties") else {
        return out;
    };
    let length = |name: &str| attr(node, name).and_then(twips);
    let size = |name: &str| length(name).filter(|l| (1440..=31_680).contains(l));
    out.width = size("page-width").unwrap_or(out.width);
    out.height = size("page-height").unwrap_or(out.height);
    out.landscape = attr(node, "print-orientation") == Some("landscape");
    let all = length("margin");
    let sides = ["margin-top", "margin-left", "margin-bottom", "margin-right"];
    out.margins = sides.map(|s| length(s).or(all).unwrap_or(1134).max(0));
    out.rtl = attr(node, "writing-mode").is_some_and(|m| m.starts_with("rl"));
    out.page_format = attr(node, "num-format")
        .filter(|f| !f.is_empty())
        .map(number_format);
    let edges = &mut out.borders;
    for (edge, side) in [
        (&mut edges.top, "top"),
        (&mut edges.left, "left"),
        (&mut edges.bottom, "bottom"),
        (&mut edges.right, "right"),
    ] {
        let line = attr(node, &format!("border-{side}")).or_else(|| attr(node, "border"));
        let space = attr(node, &format!("padding-{side}")).or_else(|| attr(node, "padding"));
        *edge = line
            .map(border)
            .filter(|b| b.style != "nil")
            .map(|mut line| {
                line.space = space.and_then(border_space).unwrap_or(0);
                line
            });
    }
    // The margins are around the header and footer here, and in Word around the text.
    for (at, style) in [(0, "header-style"), (2, "footer-style")] {
        let edge = out.margins[at];
        *(if at == 0 {
            &mut out.header
        } else {
            &mut out.footer
        }) = edge;
        let place = child(layout, style).and_then(|s| child(s, "header-footer-properties"));
        if let Some(place) = place {
            let length = |name: &str| attr(place, name).and_then(twips);
            let height = length("height")
                .or_else(|| length("min-height"))
                .unwrap_or(0);
            let gap = length(if at == 0 {
                "margin-bottom"
            } else {
                "margin-top"
            });
            out.margins[at] += height.max(LINE) + gap.unwrap_or(0);
        }
    }
    let width = out.width - out.margins[1] - out.margins[3];
    Columns::read(node, width).apply(&mut out);
    out
}

impl<'a> Masters<'a> {
    pub fn read(shared: Node<'a>) -> Self {
        let groups = || elements(shared);
        let layouts: HashMap<_, _> = groups()
            .flat_map(elements)
            .filter(|n| n.tag_name().name() == "page-layout")
            .filter_map(|n| Some((attr(n, "name")?, n)))
            .collect();
        let masters = groups().filter(|n| n.tag_name().name() == "master-styles");
        let masters = masters
            .flat_map(elements)
            .filter(|n| n.tag_name().name() == "master-page");
        let all = masters.take(MAX_MASTERS).map(|node| {
            let layout = attr(node, "page-layout-name").and_then(|n| layouts.get(n));
            let find = |kind: &str| {
                PAGES.map(|(suffix, _)| {
                    let found = child(node, &format!("{kind}{suffix}"));
                    found.filter(|n| attr(*n, "display") != Some("false"))
                })
            };
            Master {
                name: attr(node, "name").unwrap_or_default(),
                next: attr(node, "next-style-name"),
                page: layout.map(|l| page(*l)).unwrap_or_default(),
                is_mirrored: layout.is_some_and(|l| attr(*l, "page-usage") == Some("mirrored")),
                nodes: [find("header"), find("footer")],
                bands: [[None; 3]; 2],
            }
        });
        Self {
            all: all.collect(),
            empty: [None; 2],
        }
    }

    fn find(&self, name: &str) -> Option<&Master<'a>> {
        self.all.iter().find(|m| m.name == name)
    }

    pub fn has_even(&self) -> bool {
        self.all
            .iter()
            .any(|m| m.nodes.iter().any(|n| n[1].is_some()))
    }

    pub fn is_mirrored(&self) -> bool {
        self.all.iter().any(|m| m.is_mirrored)
    }

    /// The page setup for text that starts on a page of this style.
    fn section(&self, name: &str) -> Section {
        let Some(master) = self.find(name).or_else(|| self.all.first()) else {
            return Section::default();
        };
        let mut out = master.page.clone();
        // A style for one page, with another for those after it, is a different first page.
        let next = master
            .next
            .filter(|n| *n != master.name)
            .and_then(|n| self.find(n));
        let rest = next.unwrap_or(master);
        out.title_page = next.is_some() || master.nodes.iter().any(|n| n[2].is_some());
        for (at, is_header) in [(0, true), (1, false)] {
            let Some(empty) = self.empty[at] else {
                continue;
            };
            let default = rest.bands[at][0].unwrap_or(empty);
            out.bands.push((is_header, "default", default));
            if self.has_even() {
                let even = rest.bands[at][1].unwrap_or(default);
                out.bands.push((is_header, "even", even));
            }
            if out.title_page {
                let own = if next.is_some() {
                    master.bands[at][0]
                } else {
                    None
                };
                let first = master.bands[at][2].or(own).unwrap_or(empty);
                out.bands.push((is_header, "first", first));
            }
        }
        out
    }
}

/// Where the parts of the text with a page setup of their own begin and end.
#[derive(Debug, Default)]
pub struct Plan {
    /// The page setup that ends with a paragraph or table.
    pub ends: HashMap<NodeId, String>,
    pub starts: HashSet<NodeId>,
    /// The page setup of the last part.
    pub last: String,
}

/// A paragraph or table that is not inside another table.
struct Block<'a> {
    id: NodeId,
    master: Option<&'a str>,
    page_number: Option<u32>,
    /// Of the section around it.
    columns: Option<(NodeId, Columns)>,
}

fn blocks<'a>(
    parent: Node<'a>,
    styles: &Styles<'a>,
    columns: Option<&(NodeId, Columns)>,
    depth: usize,
    out: &mut Vec<Block<'a>>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for node in elements(parent) {
        let kind = node.tag_name().name();
        let family = match kind {
            "p" | "h" => "paragraph",
            "table" => "table",
            "section" => {
                let name = attr(node, "style-name").unwrap_or_default();
                let own = styles.properties(Scope::Body, "section", name);
                let own = own.map(|p| (node.id(), Columns::read(p, ROOM as i32)));
                let own = own.filter(|(_, c)| c.count > 1);
                blocks(node, styles, own.as_ref().or(columns), depth + 1, out);
                continue;
            }
            "tracked-changes" | "forms" | "frame" => continue,
            _ => {
                blocks(node, styles, columns, depth + 1, out);
                continue;
            }
        };
        let name = attr(node, "style-name");
        let of = |family| styles.master(Scope::Body, family, name?);
        let number = || {
            styles
                .full(Scope::Body, "paragraph", name)
                .props
                .page_number
        };
        out.push(Block {
            id: node.id(),
            master: of(family),
            page_number: if kind == "table" { None } else { number() },
            columns: columns.cloned(),
        });
    }
}

impl Plan {
    pub fn read<'a>(body: Node<'a>, styles: &Styles<'a>, masters: &Masters<'a>) -> Self {
        let mut all = Vec::new();
        blocks(body, styles, None, 0, &mut all);
        let mut out = Self::default();
        let mut master = all.first().and_then(|b| b.master).unwrap_or("Standard");
        let mut start = "nextPage";
        let mut number = all.first().and_then(|b| b.page_number);
        let mut before: Option<&Block<'_>> = None;
        let page =
            |master: &str, start: &'static str, number: Option<u32>, block: Option<&Block<'_>>| {
                let mut page = masters.section(master);
                page.start = start;
                page.page_start = number;
                if start == "continuous" {
                    // The first page of the part is not a first page of the style.
                    page.title_page = false;
                    page.bands.retain(|b| b.1 != "first");
                }
                if let Some((_, columns)) = block.and_then(|b| b.columns.as_ref()) {
                    columns.apply(&mut page);
                    let room = page.width - page.margins[1] - page.margins[3];
                    for (width, _) in &mut page.uneven {
                        *width = (i64::from(*width) * i64::from(room.max(1)) / ROOM) as i32;
                    }
                }
                page.xml()
            };
        for block in &all {
            if let Some(before) = before {
                let is_new_page = block.master.is_some();
                let of = |b: &Block<'_>| b.columns.as_ref().map(|c| c.0);
                if is_new_page || of(before) != of(block) {
                    out.ends
                        .insert(before.id, page(master, start, number, Some(before)));
                    out.starts.insert(block.id);
                    start = if is_new_page {
                        "nextPage"
                    } else {
                        "continuous"
                    };
                    master = block.master.unwrap_or(master);
                    number = block.page_number.filter(|_| is_new_page);
                }
            }
            before = Some(block);
        }
        out.last = page(master, start, number, before);
        out
    }
}
