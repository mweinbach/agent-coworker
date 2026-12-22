//! Styles, document settings, and how their formatting is layered.

use std::collections::HashMap;
use std::sync::Arc;

use super::numbering::Numbering;
use super::props::{Border, ParaProps, RunProps, border, flag, shading, twips};
use super::theme::Theme;
use super::xml::{NodeId, Xml};
use crate::render::Color;

/// Longest chain of styles based on each other.
const MAX_CHAIN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleKind {
    Paragraph,
    Character,
    Table,
    List,
}

#[derive(Debug, Clone)]
pub struct Style {
    pub id: String,
    pub name: String,
    pub kind: StyleKind,
    pub based_on: Option<String>,
    pub next: Option<String>,
    pub para: ParaProps,
    pub run: RunProps,
    pub table: TableFormat,
    /// Formatting for parts of a table, keyed by `w:type` such as `firstRow`.
    pub parts: HashMap<String, TablePart>,
    pub row_band: usize,
    pub column_band: usize,
}

/// Borders by side. `inside_*` apply between cells.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Borders {
    pub top: Option<Border>,
    pub left: Option<Border>,
    pub bottom: Option<Border>,
    pub right: Option<Border>,
    pub inside_h: Option<Border>,
    pub inside_v: Option<Border>,
}

impl Borders {
    pub fn read(xml: &Xml, node: NodeId, theme: &Theme) -> Self {
        let side = |names: [&str; 2]| {
            let child = names.iter().find_map(|n| xml.child(node, n))?;
            Some(border(xml, child, theme))
        };
        Self {
            top: side(["top", "top"]),
            left: side(["left", "start"]),
            bottom: side(["bottom", "bottom"]),
            right: side(["right", "end"]),
            inside_h: side(["insideH", "insideH"]),
            inside_v: side(["insideV", "insideV"]),
        }
    }

    pub fn over(self, under: &Self) -> Self {
        Self {
            top: self.top.or(under.top),
            left: self.left.or(under.left),
            bottom: self.bottom.or(under.bottom),
            right: self.right.or(under.right),
            inside_h: self.inside_h.or(under.inside_h),
            inside_v: self.inside_v.or(under.inside_v),
        }
    }
}

/// Cell padding: top, left, bottom, right.
pub type Margins = [Option<f32>; 4];

pub fn margins(xml: &Xml, node: NodeId) -> Margins {
    let side = |names: [&str; 2]| {
        let child = names.iter().find_map(|n| xml.child(node, n))?;
        twips(&xml.attr(child, "w")?).map(|v| v.clamp(0.0, 720.0))
    };
    [
        side(["top", "top"]),
        side(["left", "start"]),
        side(["bottom", "bottom"]),
        side(["right", "end"]),
    ]
}

#[derive(Debug, Clone, Default)]
pub struct TableFormat {
    pub borders: Borders,
    pub margins: Margins,
    pub fill: Option<Option<Color>>,
    pub indent: Option<f32>,
}

impl TableFormat {
    fn read(xml: &Xml, style: NodeId, theme: &Theme) -> Self {
        let tbl = xml.child(style, "tblPr");
        let part = |tag: &str| tbl.and_then(|t| xml.child(t, tag));
        Self {
            borders: part("tblBorders")
                .map_or_else(Default::default, |b| Borders::read(xml, b, theme)),
            margins: part("tblCellMar").map_or_else(Default::default, |m| margins(xml, m)),
            fill: xml
                .child(style, "tcPr")
                .and_then(|tc| shading(xml, tc, theme))
                .or_else(|| tbl.and_then(|t| shading(xml, t, theme))),
            indent: part("tblInd").and_then(|i| twips(&xml.attr(i, "w")?)),
        }
    }

    fn over(mut self, under: &Self) -> Self {
        self.borders = self.borders.over(&under.borders);
        for (mine, theirs) in self.margins.iter_mut().zip(under.margins) {
            *mine = mine.or(theirs);
        }
        self.fill = self.fill.or(under.fill);
        self.indent = self.indent.or(under.indent);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct TablePart {
    pub para: ParaProps,
    pub run: RunProps,
    pub borders: Borders,
    pub fill: Option<Option<Color>>,
}

#[derive(Debug, Clone, Default)]
pub struct Styles {
    pub list: Vec<Style>,
    index: HashMap<String, usize>,
    pub default_para: ParaProps,
    pub default_run: RunProps,
    pub normal: Option<String>,
    pub default_table: Option<String>,
}

impl Styles {
    pub fn read(xml: &Xml, theme: &Theme) -> Self {
        let mut out = Self::default();
        let root = xml.root();
        if let Some(props) = xml.path(root, &["docDefaults", "pPrDefault", "pPr"]) {
            out.default_para = ParaProps::read(xml, props, theme);
        }
        if let Some(props) = xml.path(root, &["docDefaults", "rPrDefault", "rPr"]) {
            out.default_run = RunProps::read(xml, props, theme);
        }
        for node in xml.all(root, "style") {
            let Some(id) = xml.attr(node, "styleId").map(|v| v.into_owned()) else {
                continue;
            };
            let kind = match xml.attr(node, "type").as_deref() {
                Some("character") => StyleKind::Character,
                Some("table") => StyleKind::Table,
                Some("numbering") => StyleKind::List,
                _ => StyleKind::Paragraph,
            };
            let is_default = xml.attr(node, "default").is_some_and(|v| &*v != "0");
            if is_default {
                match kind {
                    StyleKind::Paragraph => out.normal = Some(id.clone()),
                    StyleKind::Table => out.default_table = Some(id.clone()),
                    _ => {}
                }
            }
            let para = |n| ParaProps::read(xml, n, theme);
            let run = |n| RunProps::read(xml, n, theme);
            let parts = xml
                .all(node, "tblStylePr")
                .filter_map(|part| {
                    let cell = xml.child(part, "tcPr");
                    let borders = cell.and_then(|c| xml.child(c, "tcBorders"));
                    Some((
                        xml.attr(part, "type")?.into_owned(),
                        TablePart {
                            para: xml.child(part, "pPr").map_or_else(Default::default, para),
                            run: xml.child(part, "rPr").map_or_else(Default::default, run),
                            borders: borders
                                .map_or_else(Default::default, |b| Borders::read(xml, b, theme)),
                            fill: cell.and_then(|c| shading(xml, c, theme)),
                        },
                    ))
                })
                .collect();
            let band = |tag: &str| {
                xml.child(node, "tblPr")
                    .and_then(|t| xml.val(t, tag))
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1)
            };
            let name = xml.val(node, "name");
            let style = Style {
                name: name.map_or_else(|| id.clone(), |v| v.into_owned()),
                kind,
                based_on: xml.val(node, "basedOn").map(|v| v.into_owned()),
                next: xml.val(node, "next").map(|v| v.into_owned()),
                para: xml.child(node, "pPr").map_or_else(Default::default, para),
                run: xml.child(node, "rPr").map_or_else(Default::default, run),
                table: TableFormat::read(xml, node, theme),
                parts,
                row_band: band("tblStyleRowBandSize"),
                column_band: band("tblStyleColBandSize"),
                id: id.clone(),
            };
            out.index.insert(id, out.list.len());
            out.list.push(style);
        }
        out
    }

    pub fn get(&self, id: &str) -> Option<&Style> {
        Some(&self.list[*self.index.get(id)?])
    }

    /// Finds a style by id or by the name people see, ignoring case.
    pub fn find(&self, name: &str, kind: StyleKind) -> Option<&Style> {
        let squash = |s: &str| s.to_lowercase().replace([' ', '-', '_'], "");
        let wanted = squash(name);
        self.get(name).filter(|s| s.kind == kind).or_else(|| {
            self.list
                .iter()
                .find(|s| s.kind == kind && (squash(&s.id) == wanted || squash(&s.name) == wanted))
        })
    }

    /// The style and the ones it is based on, nearest first.
    pub fn chain(&self, id: &str) -> Vec<&Style> {
        let mut out: Vec<&Style> = Vec::new();
        let mut next = self.get(id);
        while let Some(style) = next {
            if out.len() >= MAX_CHAIN || out.iter().any(|s| s.id == style.id) {
                break;
            }
            out.push(style);
            next = style.based_on.as_deref().and_then(|b| self.get(b));
        }
        out
    }

    /// The heading level of a paragraph style, counted from zero.
    pub fn heading_level(&self, id: &str) -> Option<usize> {
        self.chain(id).iter().find_map(|s| {
            s.para.outline.or_else(|| {
                let name = s.name.to_lowercase();
                let digits = name.strip_prefix("heading")?.trim();
                digits
                    .parse::<usize>()
                    .ok()
                    .filter(|l| (1..=9).contains(l))
                    .map(|l| l - 1)
            })
        })
    }

    pub fn table_format(&self, id: &str) -> TableFormat {
        self.chain(id)
            .iter()
            .fold(TableFormat::default(), |acc, s| acc.over(&s.table))
    }

    /// Formatting of one part of a table, following the styles it is based on.
    pub fn table_part(&self, id: &str, part: &str) -> Option<TablePart> {
        let mut found: Option<TablePart> = None;
        for style in self.chain(id) {
            let Some(under) = style.parts.get(part) else {
                continue;
            };
            found = Some(match found {
                None => under.clone(),
                Some(over) => TablePart {
                    para: over.para.over(&under.para),
                    run: over.run.over(&under.run),
                    borders: over.borders.over(&under.borders),
                    fill: over.fill.or(under.fill),
                },
            });
        }
        found
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub even_and_odd: bool,
    pub default_tab: f32,
    /// Word 97 to 2010 add the space after one paragraph to the space before the next. Newer files
    /// use the larger one.
    pub add_spacing: bool,
    pub track_changes: bool,
    pub gutter_top: bool,
    /// Word 2013 and later line up a table's border, not its text, with the margin.
    pub table_border_at_margin: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            even_and_odd: false,
            default_tab: 36.0,
            add_spacing: false,
            track_changes: false,
            gutter_top: false,
            table_border_at_margin: true,
        }
    }
}

impl Settings {
    pub fn read(xml: &Xml) -> Self {
        let root = xml.root();
        let on = |tag: &str| flag(xml, root, tag).unwrap_or(false);
        Self {
            even_and_odd: on("evenAndOddHeaders"),
            default_tab: xml
                .val(root, "defaultTabStop")
                .and_then(|v| twips(&v))
                .filter(|v| *v > 1.0)
                .unwrap_or(36.0),
            add_spacing: xml
                .child(root, "compat")
                .is_some_and(|c| flag(xml, c, "doNotUseHTMLParagraphAutoSpacing").unwrap_or(false)),
            track_changes: on("trackRevisions"),
            gutter_top: on("gutterAtTop"),
            table_border_at_margin: xml
                .child(root, "compat")
                .into_iter()
                .flat_map(|c| xml.all(c, "compatSetting"))
                .find(|c| xml.attr(*c, "name").as_deref() == Some("compatibilityMode"))
                .and_then(|c| xml.attr(c, "val")?.parse::<u32>().ok())
                .is_some_and(|mode| mode >= 15),
        }
    }
}

/// Everything needed to work out how a paragraph or run looks.
#[derive(Debug, Clone, Default)]
pub struct Formats {
    pub theme: Theme,
    pub styles: Styles,
    pub numbering: Numbering,
    pub settings: Settings,
}

/// Formatting a table adds to the paragraphs in a cell.
#[derive(Debug, Clone, Default)]
pub struct CellText {
    pub para: ParaProps,
    pub run: RunProps,
}

/// A paragraph's formatting after every layer.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub para: ParaProps,
    /// What a run without formatting of its own looks like.
    pub run: Arc<RunProps>,
}

impl Formats {
    pub fn paragraph(&self, direct: ParaProps, cell: Option<&CellText>) -> Resolved {
        let style = direct
            .style
            .clone()
            .filter(|s| self.styles.get(s).is_some())
            .or_else(|| self.styles.normal.clone());
        let mut para = direct;
        para.style = style.clone();
        let mut run = RunProps::default();
        let number = |para: ParaProps, level: usize| match para.num_id {
            Some(id) if id != 0 => match self.numbering.level(id, level) {
                Some(l) => para.over(&ParaProps {
                    // The label's own style never becomes the paragraph's.
                    style: None,
                    num_id: None,
                    ..l.para.clone()
                }),
                None => para,
            },
            _ => para,
        };
        let mut numbered = para.num_id.is_some();
        if numbered {
            let level = para.num_level.or_else(|| {
                let style = style.as_deref()?;
                self.numbering.level_for_style(para.num_id?, style)
            });
            para.num_level = Some(level.unwrap_or(0));
            para = number(para, level.unwrap_or(0));
        }
        for s in style.iter().flat_map(|s| self.styles.chain(s)) {
            para = para.over(&s.para);
            run = run.over(&s.run);
            if !numbered && let Some(id) = s.para.num_id {
                numbered = true;
                let level = self
                    .numbering
                    .level_for_style(id, &s.id)
                    .or(para.num_level)
                    .unwrap_or(0);
                para.num_level = Some(level);
                para = number(para, level);
            }
        }
        if para.outline.is_none() {
            para.outline = style.as_deref().and_then(|s| self.styles.heading_level(s));
        }
        if let Some(cell) = cell {
            para = para.over(&cell.para);
            run = run.over(&cell.run);
        }
        Resolved {
            para: para.over(&self.styles.default_para),
            run: Arc::new(run.over(&self.styles.default_run)),
        }
    }

    pub fn run(&self, direct: RunProps, base: &RunProps) -> RunProps {
        let mut style = RunProps::default();
        for s in direct.style.iter().flat_map(|s| self.styles.chain(s)) {
            style = style.over(&s.run);
        }
        direct.over(&style.over_style(base))
    }
}
