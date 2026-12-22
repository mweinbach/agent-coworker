//! Page setup of a section.

use std::fmt::Write as _;

use super::props::{Edges, length};

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    /// How it starts: `nextPage`, `continuous`, `nextColumn`, `evenPage`, or `oddPage`.
    pub start: &'static str,
    pub width: i32,
    pub height: i32,
    pub landscape: bool,
    /// Top, left, bottom, right. A negative top or bottom stays the same under a tall header.
    pub margins: [i32; 4],
    pub header: i32,
    pub footer: i32,
    pub gutter: i32,
    pub borders: Edges,
    /// Whether the page borders are measured from the edge of the page, and which pages have them.
    pub borders_from_page: bool,
    pub borders_on: &'static str,
    /// Lines between numbered ones, the first number, distance from the text, and when it restarts.
    pub line_numbers: Option<(u16, u16, i32, &'static str)>,
    pub page_format: Option<&'static str>,
    pub page_start: Option<u32>,
    pub columns: u16,
    pub column_gap: i32,
    /// Width of each column and the space after it, when they are not all the same.
    pub uneven: Vec<(i32, i32)>,
    pub column_line: bool,
    pub title_page: bool,
    pub vertical: Option<&'static str>,
    pub rtl: bool,
    /// The kind of document grid and the height of its lines.
    pub grid: Option<(&'static str, i32)>,
    pub footnote_format: Option<&'static str>,
    pub endnote_format: Option<&'static str>,
    /// Whether it is a header, which pages it is for, and its place in the document's list.
    pub bands: Vec<(bool, &'static str, usize)>,
}

impl Default for Section {
    fn default() -> Self {
        Self {
            start: "nextPage",
            width: 12_240,
            height: 15_840,
            landscape: false,
            margins: [1440, 1800, 1440, 1800],
            header: 720,
            footer: 720,
            gutter: 0,
            borders: Edges::default(),
            borders_from_page: false,
            borders_on: "allPages",
            line_numbers: None,
            page_format: None,
            page_start: None,
            columns: 1,
            column_gap: 720,
            uneven: Vec::new(),
            column_line: false,
            title_page: false,
            vertical: None,
            rtl: false,
            grid: None,
            footnote_format: None,
            endnote_format: None,
            bands: Vec::new(),
        }
    }
}

impl Section {
    /// Puts back what a damaged file leaves without room for text.
    fn settle(&self) -> ([i32; 2], [i32; 4]) {
        let usual = Self::default();
        let side = |value: i32, usual: i32| match value {
            144..=31_680 => value,
            _ => usual,
        };
        let (width, height) = (
            side(self.width, usual.width),
            side(self.height, usual.height),
        );
        let mut margins = self.margins.map(length);
        margins[1] = margins[1].max(0);
        margins[3] = margins[3].max(0);
        let gutter = length(self.gutter).max(0);
        if margins[1] + margins[3] + gutter + 144 > width {
            margins[1] = width / 10;
            margins[3] = width / 10;
        }
        if margins[0].abs() + margins[2].abs() + 144 > height {
            margins[0] = height / 10;
            margins[2] = height / 10;
        }
        ([width, height], margins)
    }

    pub fn xml(&self) -> String {
        let mut out = String::from("<w:sectPr>");
        for (header, pages, index) in &self.bands {
            let tag = if *header { "header" } else { "footer" };
            let _ = write!(
                out,
                r#"<w:{tag}Reference w:type="{pages}" r:id="rIdB{index}"/>"#
            );
        }
        for (tag, format) in [
            ("footnotePr", self.footnote_format),
            ("endnotePr", self.endnote_format),
        ] {
            if let Some(format) = format {
                let _ = write!(out, r#"<w:{tag}><w:numFmt w:val="{format}"/></w:{tag}>"#);
            }
        }
        let _ = write!(out, r#"<w:type w:val="{}"/>"#, self.start);
        let ([width, height], [top, left, bottom, right]) = self.settle();
        let _ = write!(out, r#"<w:pgSz w:w="{width}" w:h="{height}""#);
        if self.landscape {
            out.push_str(r#" w:orient="landscape""#);
        }
        let _ = write!(
            out,
            r#"/><w:pgMar w:top="{top}" w:right="{right}" w:bottom="{bottom}" w:left="{left}" w:header="{}" w:footer="{}" w:gutter="{}"/>"#,
            length(self.header).max(0),
            length(self.footer).max(0),
            length(self.gutter).max(0)
        );
        if self.borders != Edges::default() {
            let mut borders = String::new();
            self.borders.write("pgBorders", ["", ""], &mut borders);
            let from = if self.borders_from_page {
                "page"
            } else {
                "text"
            };
            out.push_str(&borders.replacen(
                "<w:pgBorders>",
                &format!(
                    r#"<w:pgBorders w:display="{}" w:offsetFrom="{from}">"#,
                    self.borders_on
                ),
                1,
            ));
        }
        if let Some((by, start, distance, restart)) = self.line_numbers {
            let _ = write!(
                out,
                r#"<w:lnNumType w:countBy="{}" w:start="{start}""#,
                by.clamp(1, 100)
            );
            if distance > 0 {
                let _ = write!(out, r#" w:distance="{}""#, length(distance));
            }
            let _ = write!(out, r#" w:restart="{restart}"/>"#);
        }
        if self.page_format.is_some() || self.page_start.is_some() {
            out.push_str("<w:pgNumType");
            if let Some(format) = self.page_format {
                let _ = write!(out, r#" w:fmt="{format}""#);
            }
            if let Some(start) = self.page_start {
                let _ = write!(out, r#" w:start="{}""#, start.min(2_147_483_646));
            }
            out.push_str("/>");
        }
        self.write_columns(&mut out);
        if let Some(vertical) = self.vertical {
            let _ = write!(out, r#"<w:vAlign w:val="{vertical}"/>"#);
        }
        if self.title_page {
            out.push_str("<w:titlePg/>");
        }
        if self.rtl {
            out.push_str("<w:bidi/>");
        }
        if let Some((kind, pitch)) = self.grid {
            let _ = write!(
                out,
                r#"<w:docGrid w:type="{kind}" w:linePitch="{}"/>"#,
                length(pitch).max(1)
            );
        }
        out.push_str("</w:sectPr>");
        out
    }

    fn write_columns(&self, out: &mut String) {
        let count = self.columns.clamp(1, 45);
        if count == 1 {
            return;
        }
        let line = if self.column_line {
            r#" w:sep="1""#
        } else {
            ""
        };
        let gap = length(self.column_gap).max(0);
        if self.uneven.len() == usize::from(count) {
            let _ = write!(
                out,
                r#"<w:cols w:num="{count}"{line} w:space="{gap}" w:equalWidth="0">"#
            );
            for (width, space) in &self.uneven {
                let _ = write!(
                    out,
                    r#"<w:col w:w="{}" w:space="{}"/>"#,
                    length(*width).max(1),
                    length(*space).max(0)
                );
            }
            out.push_str("</w:cols>");
        } else {
            let _ = write!(out, r#"<w:cols w:num="{count}"{line} w:space="{gap}"/>"#);
        }
    }
}
