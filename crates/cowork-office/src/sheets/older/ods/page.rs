//! How a table is printed: its paper, its margins, and the texts around it.

use super::Reader;
use super::sheet::Table;
use super::text::Text;
use super::values::{points, share};
use crate::sheets::model::{Area, MAX_COLS, col_name};
use crate::sheets::older::formula::sheet_prefix;
use crate::sheets::xml::{Element, Node};

const INCH: f64 = 72.0;
/// The longest text that Excel accepts above or below a page.
const MAX_TEXT: usize = 255;

/// The number of a paper from its width and height in points.
fn paper(width: f64, height: f64) -> Option<u32> {
    const MM: f64 = INCH / 25.4;
    const PAPERS: [(u32, f64, f64); 12] = [
        (1, 612.0, 792.0),
        (3, 792.0, 1_224.0),
        (5, 612.0, 1_008.0),
        (7, 522.0, 756.0),
        (8, 297.0 * MM, 420.0 * MM),
        (9, 210.0 * MM, 297.0 * MM),
        (11, 148.0 * MM, 210.0 * MM),
        (12, 257.0 * MM, 364.0 * MM),
        (13, 182.0 * MM, 257.0 * MM),
        (20, 297.0, 684.0),
        (27, 110.0 * MM, 220.0 * MM),
        (28, 162.0 * MM, 229.0 * MM),
    ];
    let (short, long) = (width.min(height), width.max(height));
    let found = PAPERS
        .iter()
        .find(|p| (p.1 - short).abs() < 3.0 && (p.2 - long).abs() < 3.0);
    found.map(|p| p.0)
}

/// The text of one part, with the codes that Excel has for fields.
fn codes(e: &Element, out: &mut String) {
    for node in &e.children {
        let child = match node {
            Node::Text(raw) => {
                let text = crate::zip_guard::unescape_xml_str(raw);
                let words: Vec<&str> = text.split(['\n', '\r', '\t']).collect();
                out.push_str(&words.join(" ").replace('&', "&&"));
                continue;
            }
            Node::Element(child) => child,
            Node::Raw(_) => continue,
        };
        match child.local() {
            "sheet-name" => out.push_str("&A"),
            "page-number" => out.push_str("&P"),
            "page-count" => out.push_str("&N"),
            "date" => out.push_str("&D"),
            "time" => out.push_str("&T"),
            "file-name" => {
                if child.attr("text:display").as_deref() == Some("full") {
                    out.push_str("&Z");
                }
                out.push_str("&F");
            }
            "s" | "tab" | "line-break" => out.push_str(&if child.local() == "line-break" {
                "\n".to_owned()
            } else {
                Text::of_paragraph(&Element::new("text:p").with_child(child.clone())).plain()
            }),
            _ => codes(child, out),
        }
    }
}

/// The text above or below a page in the parts that it has.
fn page_text(e: &Element) -> String {
    let lines = |e: &Element| {
        let mut out = String::new();
        for (i, line) in e.all("p").enumerate() {
            if i > 0 {
                out.push('\n');
            }
            codes(line, &mut out);
        }
        out
    };
    let mut out = String::new();
    let regions = [
        ("region-left", "&L"),
        ("region-center", "&C"),
        ("region-right", "&R"),
    ];
    for (name, code) in regions {
        let text = e.child(name).map(lines).unwrap_or_default();
        if !text.is_empty() {
            out.push_str(code);
            out.push_str(&text);
        }
    }
    let whole = lines(e);
    if out.is_empty() && !whole.is_empty() {
        out = format!("&C{whole}");
    }
    out
}

impl Reader<'_, '_> {
    pub fn read_page(&mut self, style: &str, table: &mut Table) {
        let master = self
            .styles
            .find("table", style)
            .and_then(|s| s.attr("style:master-page-name"))
            .and_then(|name| self.styles.masters.get(&name));
        let Some(master) = master else { return };
        let layout = master
            .attr("style:page-layout-name")
            .and_then(|name| self.styles.layouts.get(&name));
        let page = &mut table.settings.page;
        let is_shown = |e: &&Element| e.flag("style:display", true);
        let area = |name: &str| {
            let own = layout?.child(name)?.child("header-footer-properties")?;
            let height = own.attr("svg:height").or_else(|| own.attr("fo:min-height"));
            let gap = if name == "header-style" {
                "fo:margin-bottom"
            } else {
                "fo:margin-top"
            };
            let size = |v: Option<String>| v.and_then(|v| points(&v)).unwrap_or(0.0);
            Some(size(height) + size(own.attr(gap)))
        };
        let head = master.child("header").filter(is_shown);
        let foot = master.child("footer").filter(is_shown);
        let mut is_long = false;
        for (i, name) in [
            "header",
            "footer",
            "header-left",
            "footer-left",
            "header-first",
            "footer-first",
        ]
        .into_iter()
        .enumerate()
        {
            let Some(own) = master.child(name).filter(is_shown) else {
                continue;
            };
            let text = page_text(own);
            if text.encode_utf16().count() > MAX_TEXT {
                is_long = true;
                continue;
            }
            page.has_even |= i / 2 == 1;
            page.has_first |= i / 2 == 2;
            page.texts[i] = text;
        }
        // Pages that differ in one of the two texts share the other one.
        for (is_on, from) in [(page.has_even, 2), (page.has_first, 4)] {
            for i in 0..2 {
                let name = ["header", "footer"][i];
                let name = format!("{name}-{}", if from == 2 { "left" } else { "first" });
                if is_on
                    && !master
                        .child(&name)
                        .is_some_and(|e| e.flag("style:display", true))
                {
                    page.texts[from + i] = page.texts[i].clone();
                }
            }
        }
        if is_long {
            self.book.note(
                "Texts above or below printed pages that are too long for Excel are left out.",
            );
        }
        let Some(own) = layout.and_then(|l| l.child("page-layout-properties")) else {
            return;
        };
        let length = |name: &str| own.attr(name).and_then(|v| points(&v));
        let margin =
            |side: &str| length(&format!("fo:margin-{side}")).or_else(|| length("fo:margin"));
        let (top, bottom) = (margin("top"), margin("bottom"));
        let above = head.and_then(|_| area("header-style")).unwrap_or(0.0);
        let below = foot.and_then(|_| area("footer-style")).unwrap_or(0.0);
        page.margins = [
            margin("left"),
            margin("right"),
            top.map(|t| t + above),
            bottom.map(|b| b + below),
        ]
        .map(|m| m.map(|m| m / INCH));
        page.header_margin = top.map(|m| m / INCH);
        page.footer_margin = bottom.map(|m| m / INCH);
        let mut setup = Element::new("pageSetup");
        let size = length("fo:page-width").zip(length("fo:page-height"));
        if let Some(paper) = size.and_then(|(w, h)| paper(w, h)) {
            setup.set_attr("paperSize", &paper.to_string());
        }
        if let Some(scale) = own.attr("style:scale-to").and_then(|s| share(&s)) {
            let scale = (scale * 100.0).round().clamp(10.0, 400.0);
            if scale != 100.0 {
                setup.set_attr("scale", &scale.to_string());
            }
        }
        let count = |name: &str| {
            let value = own
                .index(&format!("style:{name}"))
                .or_else(|| own.index(&format!("loext:{name}")));
            value.map(|v| v.min(32_767))
        };
        let sides = [count("scale-to-X"), count("scale-to-Y")];
        let pages = count("scale-to-pages").filter(|p| *p > 0);
        if sides.iter().flatten().any(|n| *n > 0) {
            table.settings.fits_page = true;
            for (name, value) in ["fitToWidth", "fitToHeight"].into_iter().zip(sides) {
                let value = value.unwrap_or(0);
                if value != 1 {
                    setup.set_attr(name, &value.to_string());
                }
            }
        } else if let Some(pages) = pages {
            // Excel has no limit for all pages together, so the sheet is as wide as one of them.
            table.settings.fits_page = true;
            setup.set_attr("fitToHeight", &pages.to_string());
        }
        let first = own.index("style:first-page-number").filter(|n| *n > 0);
        if let Some(first) = first {
            setup.set_attr("firstPageNumber", &first.to_string());
        }
        if own.attr("style:print-page-order").as_deref() == Some("ltr") {
            setup.set_attr("pageOrder", "overThenDown");
        }
        let is_wide = own.attr("style:print-orientation").as_deref() == Some("landscape");
        setup.set_attr(
            "orientation",
            if is_wide { "landscape" } else { "portrait" },
        );
        let printed = own.attr("style:print").unwrap_or_default();
        let prints = |what: &str| printed.split_whitespace().any(|p| p == what);
        if prints("annotations") {
            setup.set_attr("cellComments", "atEnd");
        }
        if first.is_some() {
            setup.set_attr("useFirstPageNumber", "1");
        }
        page.setup = Some(setup);
        page.prints_grid = prints("grid");
        page.prints_headings = prints("headers");
        let centered = own.attr("style:table-centering").unwrap_or_default();
        page.is_centered = (
            matches!(centered.as_str(), "horizontal" | "both"),
            matches!(centered.as_str(), "vertical" | "both"),
        );
    }

    /// The names that Excel has for what is printed, and for what is on every page.
    pub fn add_print_names(&mut self, table: &Table) {
        let own = sheet_prefix(None, &table.name, None);
        let mut add = |name: &str, text: String| {
            let name = Element::new("definedName")
                .with("name", name)
                .with("localSheetId", table.place)
                .with_text(&text);
            self.book.names.push(name);
        };
        let fixed = |a: Area| {
            let (left, right) = (col_name(a.left), col_name(a.right));
            format!("{own}!${left}${}:${right}${}", a.top + 1, a.bottom + 1)
        };
        let ranges = table.tag.attr("table:print-ranges").unwrap_or_default();
        let ranges: Vec<String> = self
            .formulas
            .areas(&ranges)
            .into_iter()
            .take(200)
            .map(fixed)
            .collect();
        if !ranges.is_empty() {
            add("_xlnm.Print_Area", ranges.join(","));
        }
        let mut titles = Vec::new();
        if let Some((first, last)) = table.header_columns {
            titles.push(format!(
                "{own}!${}:${}",
                col_name(first),
                col_name(last.min(MAX_COLS - 1))
            ));
        }
        if let Some((first, last)) = table.header_rows {
            titles.push(format!("{own}!${}:${}", first + 1, last + 1));
        }
        if !titles.is_empty() {
            add("_xlnm.Print_Titles", titles.join(","));
        }
    }
}
