//! Page setup, of the whole document and of each section.

use super::super::wml::{Edges, Paint, Section};
use super::looks::apply_border;

/// The page setup being read, and what each section starts out with.
#[derive(Debug, Clone)]
pub struct Pages {
    usual: Section,
    pub page: Section,
    /// The page border that the next words are about.
    border: Option<usize>,
    /// The column whose width comes next.
    column: usize,
    /// The distance between lines, which counts only when the section asks for it.
    pitch: i32,
}

fn number_format(word: &str) -> Option<&'static str> {
    Some(match word {
        "dec" => "decimal",
        "ucrm" => "upperRoman",
        "lcrm" => "lowerRoman",
        "ucltr" => "upperLetter",
        "lcltr" => "lowerLetter",
        _ => return None,
    })
}

/// The number format for notes, by the end of its word.
pub fn note_format(word: &str) -> Option<&'static str> {
    Some(match word {
        "nar" => "decimal",
        "nalc" => "lowerLetter",
        "nauc" => "upperLetter",
        "nrlc" => "lowerRoman",
        "nruc" => "upperRoman",
        "nchi" => "chicago",
        _ => return None,
    })
}

impl Default for Pages {
    fn default() -> Self {
        let usual = Section::default();
        Self {
            page: usual.clone(),
            usual,
            border: None,
            column: 0,
            pitch: 0,
        }
    }
}

impl Pages {
    /// The section's page setup. The next one starts with the same, but its own headers.
    pub fn end_section(&mut self) -> String {
        let xml = self.page.xml();
        self.page.bands.clear();
        xml
    }

    /// Words for the whole document, which are also the start for its sections.
    fn document_word(&mut self, word: &str, number: i32) -> bool {
        for page in [&mut self.usual, &mut self.page] {
            match word {
                "paperw" => page.width = number,
                "paperh" => page.height = number,
                "margt" => page.margins[0] = number,
                "margl" => page.margins[1] = number,
                "margb" => page.margins[2] = number,
                "margr" => page.margins[3] = number,
                "gutter" => page.gutter = number,
                "landscape" => page.landscape = true,
                _ => return false,
            }
        }
        true
    }

    fn border_word(&mut self, word: &str, number: i32, color: Paint) -> bool {
        if let Some(side) = word.strip_prefix("pgbrdr") {
            let side = ["t", "l", "b", "r"].iter().position(|s| *s == side);
            if side.is_some() {
                self.border = side;
            }
            return side.is_some();
        }
        let Some(side) = self.border else {
            return false;
        };
        let Edges {
            top,
            left,
            bottom,
            right,
            ..
        } = &mut self.page.borders;
        let edge = [top, left, bottom, right].into_iter().nth(side);
        edge.is_some_and(|edge| apply_border(&mut [edge], word, number, color))
    }

    pub fn leave_border(&mut self) {
        self.border = None;
    }

    fn columns(&mut self, word: &str, number: i32) -> bool {
        let page = &mut self.page;
        match word {
            "cols" => {
                page.columns = number.clamp(1, 45) as u16;
                page.uneven.clear();
            }
            "colsx" => page.column_gap = number,
            "linebetcol" => page.column_line = true,
            "colno" => self.column = usize::try_from(number - 1).unwrap_or(0),
            "colw" | "colsr" => {
                let count = usize::from(page.columns);
                if self.column < count {
                    page.uneven.resize(count, (0, 0));
                    let column = &mut page.uneven[self.column];
                    *(if word == "colw" {
                        &mut column.0
                    } else {
                        &mut column.1
                    }) = number;
                }
            }
            _ => return false,
        }
        true
    }

    /// Applies a control word. False when it says nothing about pages.
    pub fn apply(&mut self, word: &str, value: Option<i32>, color: &dyn Fn(i32) -> Paint) -> bool {
        let number = value.unwrap_or(0);
        if self.document_word(word, number)
            || self.columns(word, number)
            || self.border_word(word, number, color(number))
        {
            return true;
        }
        let page = &mut self.page;
        let short = number.clamp(0, 32_767) as u16;
        match word {
            "sectd" => {
                let bands = std::mem::take(&mut page.bands);
                *page = Section {
                    bands,
                    ..self.usual.clone()
                };
                self.border = None;
                self.column = 0;
            }
            "sbknone" => page.start = "continuous",
            "sbkcol" => page.start = "nextColumn",
            "sbkpage" => page.start = "nextPage",
            "sbkeven" => page.start = "evenPage",
            "sbkodd" => page.start = "oddPage",
            "pgwsxn" => page.width = number,
            "pghsxn" => page.height = number,
            "margtsxn" => page.margins[0] = number,
            "marglsxn" => page.margins[1] = number,
            "margbsxn" => page.margins[2] = number,
            "margrsxn" => page.margins[3] = number,
            "guttersxn" => page.gutter = number,
            "lndscpsxn" => page.landscape = true,
            "headery" => page.header = number,
            "footery" => page.footer = number,
            "titlepg" => page.title_page = true,
            "rtlsect" => page.rtl = true,
            "vertalc" => page.vertical = Some("center"),
            "vertalj" => page.vertical = Some("both"),
            "vertalb" => page.vertical = Some("bottom"),
            "pgnstarts" => page.page_start = u32::try_from(number).ok(),
            "pgnrestart" => drop(page.page_start.get_or_insert(1)),
            "pgncont" => page.page_start = None,
            "linemod" => {
                page.line_numbers = (short > 0).then_some((short, 1, 0, "newPage"));
            }
            // Word says some of these also for pages without line numbers.
            "linex" | "linestarts" | "linerestart" | "lineppage" | "linecont" => {
                if let Some(lines) = &mut page.line_numbers {
                    match word {
                        "linex" => lines.2 = number,
                        "linestarts" => lines.1 = short,
                        "linerestart" => lines.3 = "newSection",
                        "lineppage" => lines.3 = "newPage",
                        _ => lines.3 = "continuous",
                    }
                }
            }
            "sectlinegrid" => self.pitch = number,
            "sectspecifyl" | "sectspecifycl" => {
                page.grid = Some(("lines", self.pitch)).filter(|g| g.1 > 0);
            }
            _ => {
                if let Some(format) = word.strip_prefix("pgn").and_then(number_format) {
                    page.page_format = Some(format);
                } else if let Some(format) = word.strip_prefix("sftn").and_then(note_format) {
                    page.footnote_format = Some(format);
                } else if let Some(format) = word.strip_prefix("saftn").and_then(note_format) {
                    page.endnote_format = Some(format);
                } else {
                    return false;
                }
            }
        }
        true
    }

    /// Notes a header or footer of this section. The last one for the same pages counts.
    pub fn add_band(&mut self, header: bool, pages: &'static str, index: usize) {
        let bands = &mut self.page.bands;
        bands.retain(|b| (b.0, b.1) != (header, pages));
        bands.push((header, pages, index));
    }
}
