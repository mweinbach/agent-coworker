//! Page setup, headers and footers, tables of contents, and document properties.

use crate::docs::content::{Block, Para};
use crate::docs::document::Which;
use crate::docs::layout::{self, Cache, Options, each_para};
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, Xml, escape};
use crate::render::PageSelection;

use super::blocks::paragraphs_in;
use super::format::{self, SECTION, tw};
use super::spec::{BandSpec, PageSpec};
use super::text::{runs_of, split_after, split_before};
use super::{At, Editor, MAIN_NS};

/// Entries in one table of contents.
const MAX_ENTRIES: usize = 20_000;

impl Editor {
    /// The `w:sectPr` of a section, created for a document that has none.
    pub(super) fn section_node(&mut self, index: usize) -> Result<NodeId, String> {
        let sections = self.docx.sections();
        let section = sections.get(index).ok_or_else(|| {
            format!(
                "There is no section {}: the document has {}.",
                index + 1,
                sections.len()
            )
        })?;
        if let Some(node) = section.node {
            return Ok(node);
        }
        let body = self.docx.body();
        let main = self.docx.main.clone();
        let xml = self.docx.xml_mut(&main);
        let node = xml.fragment(
            r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
        )?;
        xml.append(body, node);
        Ok(node)
    }

    /// The sections an operation is about: one, counted from 1, or all.
    pub(super) fn section_range(&self, section: Option<usize>) -> Result<Vec<usize>, String> {
        let count = self.docx.sections().len();
        match section {
            None => Ok((0..count).collect()),
            Some(n) if (1..=count).contains(&n) => Ok(vec![n - 1]),
            Some(n) => Err(format!(
                "There is no section {n}: the document has {count}."
            )),
        }
    }

    pub(super) fn page_setup(&mut self, node: NodeId, page: &PageSpec) -> Result<(), String> {
        let main = self.docx.main.clone();
        let sections = self.docx.sections();
        let now = sections
            .iter()
            .find(|s| s.node == Some(node))
            .ok_or("This section is missing.")?;
        let (mut width, mut height) = (now.width, now.height);
        let xml = self.docx.xml_mut(&main);
        if let Some(size) = &page.size {
            let (w, h) = match size.to_ascii_lowercase().as_str() {
                "letter" => (612.0, 792.0),
                "legal" => (612.0, 1008.0),
                "tabloid" => (792.0, 1224.0),
                "a3" => (841.9, 1190.55),
                "a4" => (595.3, 841.9),
                "a5" => (419.55, 595.3),
                _ => {
                    return Err(format!(
                        "\"{size}\" is not a page size. Use letter, legal, tabloid, a3, a4, a5, or width and height."
                    ));
                }
            };
            (width, height) = if width > height { (h, w) } else { (w, h) };
        }
        width = page.width.unwrap_or(width);
        height = page.height.unwrap_or(height);
        match page.orientation.as_deref() {
            Some("landscape") if height > width => std::mem::swap(&mut width, &mut height),
            Some("portrait") if width > height => std::mem::swap(&mut width, &mut height),
            None | Some("landscape" | "portrait") => {}
            Some(other) => {
                return Err(format!(
                    "\"{other}\" is not an orientation. Use portrait or landscape."
                ));
            }
        }
        if !(72.0..=1584.0).contains(&width) || !(72.0..=1584.0).contains(&height) {
            return Err("A page must be 72 to 1584 points wide and high.".into());
        }
        if (width, height) != (now.width, now.height) {
            let size = format::ensure(xml, node, "pgSz", SECTION)?;
            xml.set_attr(size, "w:w", &tw(width)?.to_string());
            xml.set_attr(size, "w:h", &tw(height)?.to_string());
            xml.remove_attr(size, "code");
            if width > height {
                xml.set_attr(size, "w:orient", "landscape");
            } else {
                xml.remove_attr(size, "orient");
            }
        }
        let margins = [
            ("w:top", page.margin_top, now.margins[0]),
            ("w:left", page.margin_left, now.margins[1]),
            ("w:bottom", page.margin_bottom, now.margins[2]),
            ("w:right", page.margin_right, now.margins[3]),
        ];
        let value = |i: usize| margins[i].1.unwrap_or(margins[i].2);
        if value(1) + value(3) > width - 36.0 || value(0) + value(2) > height - 36.0 {
            return Err("These margins leave no room for text.".into());
        }
        if margins.iter().any(|m| m.1.is_some()) {
            let known = xml.child(node, "pgMar").is_some();
            let margin = format::ensure(xml, node, "pgMar", SECTION)?;
            if !known {
                for (name, _, value) in &margins {
                    xml.set_attr(margin, name, &tw(*value)?.to_string());
                }
                for name in ["w:header", "w:footer"] {
                    xml.set_attr(margin, name, "720");
                }
                xml.set_attr(margin, "w:gutter", "0");
            }
            for (name, value, _) in &margins {
                if let Some(value) = value {
                    xml.set_attr(margin, name, &tw(value.max(0.0))?.to_string());
                }
            }
        }
        if page.columns.is_some() || page.column_gap.is_some() {
            let count = page.columns.unwrap_or(now.columns.len());
            if !(1..=12).contains(&count) {
                return Err("A section can have 1 to 12 columns.".into());
            }
            let gap = tw(page.column_gap.unwrap_or(36.0).max(0.0))?;
            format::put(
                xml,
                node,
                &format!(r#"<w:cols w:num="{count}" w:space="{gap}"/>"#),
                SECTION,
            )?;
        }
        if let Some(first) = page.first_page_number {
            let number = format::ensure(xml, node, "pgNumType", SECTION)?;
            xml.set_attr(number, "w:start", &first.clamp(0, 32_767).to_string());
        }
        Ok(())
    }

    /// Sets or removes a header or footer.
    pub(super) fn set_band(
        &mut self,
        header: bool,
        section: Option<usize>,
        pages: Option<&str>,
        content: Option<&BandSpec>,
    ) -> Result<Vec<(String, NodeId)>, String> {
        let which = match pages.unwrap_or("default") {
            "default" | "all" => Which::Default,
            "first" => Which::First,
            "even" => Which::Even,
            other => {
                return Err(format!(
                    "\"{other}\" is not a kind of page. Use default, first, or even."
                ));
            }
        };
        let (tag, root, folder) = if header {
            ("headerReference", "hdr", "word/header")
        } else {
            ("footerReference", "ftr", "word/footer")
        };
        let targets = self.section_range(section)?;
        let main = self.docx.main.clone();
        for index in &targets {
            let node = self.section_node(*index)?;
            let old = {
                let xml = self.docx.xml(&main);
                xml.all(node, tag)
                    .find(|r| xml.attr(*r, "type").as_deref().unwrap_or("default") == which.name())
            };
            if let Some(old) = old {
                self.docx.xml_mut(&main).detach(old);
            }
        }
        let first = self.section_node(targets[0])?;
        if which == Which::First {
            for index in &targets {
                let node = self.section_node(*index)?;
                format::put(self.docx.xml_mut(&main), node, "<w:titlePg/>", SECTION)?;
            }
        }
        if which == Which::Even {
            self.turn_on("evenAndOddHeaders")?;
        }
        // Removing one still needs an empty part where an earlier section would show through.
        let blank = BandSpec::default();
        let content = match content {
            Some(content) => content,
            None if targets[0] == 0 => return Ok(Vec::new()),
            None => &blank,
        };
        let style = self.style_id(
            if header { "Header" } else { "Footer" },
            StyleKind::Paragraph,
        )?;
        let page = &self.docx.sections()[targets[0]];
        let width = page.width - page.margins[1] - page.margins[3];
        let (center, right) = (tw(width / 2.0)?, tw(width)?);
        let mut clear = String::new();
        if let Some(known) = self.docx.formats.styles.get(&style) {
            for tab in &known.para.tabs {
                let at = tw(tab.position)?;
                if at != center && at != right {
                    clear.push_str(&format!(r#"<w:tab w:val="clear" w:pos="{at}"/>"#));
                }
            }
        }
        let parts =
            [&content.left, &content.center, &content.right].map(|t| t.as_deref().unwrap_or(""));
        let mut runs = band_runs(parts[0]);
        if !parts[1].is_empty() || !parts[2].is_empty() {
            runs.push_str("<w:r><w:tab/></w:r>");
            runs.push_str(&band_runs(parts[1]));
        }
        if !parts[2].is_empty() {
            runs.push_str("<w:r><w:tab/></w:r>");
            runs.push_str(&band_runs(parts[2]));
        }
        let name = self.docx.package.free_name(folder);
        let kind = if header { "header" } else { "footer" };
        self.docx.package.add_part(
            &name,
            &format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml"),
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{root} {MAIN_NS}><w:p><w:pPr><w:pStyle w:val="{}"/><w:tabs>{clear}<w:tab w:val="center" w:pos="{center}"/><w:tab w:val="right" w:pos="{right}"/></w:tabs></w:pPr>{runs}</w:p></w:{root}>"#,
                escape(&style)
            ),
        )?;
        let id = self.docx.package.relate(&main, kind, &name, false)?;
        self.docx.load(&name)?;
        let xml = self.docx.xml_mut(&main);
        let node = xml.fragment(&format!(
            r#"<w:{tag} w:type="{}" r:id="{id}"/>"#,
            which.name()
        ))?;
        xml.insert(first, 0, node);
        let xml = self.docx.xml(&name);
        let paras = xml.all(xml.root(), "p");
        Ok(paras.map(|node| (name.clone(), node)).collect())
    }

    // --- Tables of contents -----------------------------------------------------------------

    /// Puts a table of contents in place of a paragraph. Its entries are filled in at the end.
    pub(super) fn contents(
        &mut self,
        at: &At,
        title: Option<&str>,
        levels: usize,
    ) -> Result<NodeId, String> {
        if !(1..=6).contains(&levels) {
            return Err("A table of contents can show 1 to 6 levels.".into());
        }
        let heading = self.style_id("TOC Heading", StyleKind::Paragraph)?;
        let title = title.unwrap_or("Contents");
        let title = if title.trim().is_empty() {
            String::new()
        } else {
            format!(
                r#"<w:p><w:pPr><w:pStyle w:val="{}"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
                escape(&heading),
                escape(title)
            )
        };
        let xml = self.docx.xml_mut(&at.part);
        let block = xml.fragment(&format!(
            r#"<w:sdt><w:sdtPr><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj></w:sdtPr><w:sdtContent>{title}<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-{levels}" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:sdtContent></w:sdt>"#
        ))?;
        xml.replace(at.node, block);
        self.contents_due = true;
        let first = xml.path(block, &["sdtContent", "p"]);
        Ok(first.unwrap_or(block))
    }

    /// How many tables of contents can be updated, and how many are left as they are.
    pub(super) fn count_contents(&self) -> (usize, usize) {
        let (fields, left) = contents_fields(self.docx.xml(&self.docx.main), self.docx.body());
        (fields.len(), left)
    }

    /// Rebuilds every table of contents from the headings, with page numbers from the layout.
    pub(super) fn fill_contents(&mut self) -> Result<(), String> {
        let main = self.docx.main.clone();
        for level in 1..=3 {
            self.style_id(&format!("TOC {level}"), StyleKind::Paragraph)?;
        }
        let mut numbers: Vec<(NodeId, String)> = Vec::new();
        let (fields, _) = contents_fields(self.docx.xml(&main), self.docx.body());
        for field in fields {
            let blocks = self.docx.body_blocks();
            let mut headings: Vec<std::sync::Arc<Para>> = Vec::new();
            let levels = field.levels;
            for block in &blocks {
                // Headings in tables are left out, as Word does for most tables.
                if let Block::Para(p) = block
                    && p.props.outline.is_some_and(|l| l < levels)
                    && !p.text.trim().is_empty()
                    && !field.paras.contains(&p.node)
                    && !self.is_contents_title(p)
                {
                    headings.push(p.clone());
                }
            }
            headings.truncate(MAX_ENTRIES);
            let first = At {
                part: main.clone(),
                node: field.paras[0],
            };
            let right = tw(self.room(&first))?;
            let mut entries = Vec::with_capacity(headings.len());
            for heading in &headings {
                let mark = self.bookmark(&main, heading)?;
                let level = heading.props.outline.unwrap_or(0) + 1;
                let style = self.style_id(&format!("TOC {level}"), StyleKind::Paragraph)?;
                let text: String = heading
                    .text
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .filter(|c| !super::text::is_kept(*c))
                    .collect();
                let number =
                    heading
                        .label
                        .as_ref()
                        .filter(|l| !l.bullet)
                        .map_or_else(String::new, |l| {
                            format!(
                                r#"<w:r><w:t xml:space="preserve">{}  </w:t></w:r>"#,
                                escape(&l.text)
                            )
                        });
                entries.push((
                    heading.id.clone(),
                    format!(
                        r#"<w:p><w:pPr><w:pStyle w:val="{}"/><w:tabs><w:tab w:val="right" w:leader="dot" w:pos="{right}"/></w:tabs></w:pPr><w:hyperlink w:anchor="{mark}" w:history="1">{number}<w:r><w:t xml:space="preserve">{}</w:t></w:r><w:r><w:tab/></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGEREF {mark} \h </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:hyperlink></w:p>"#,
                        escape(&style),
                        escape(text.trim()),
                    ),
                ));
            }
            let xml = self.docx.xml_mut(&main);
            let mut nodes = Vec::new();
            for (id, entry) in &entries {
                let node = xml.fragment(entry)?;
                // The number sits just before the end of the field.
                let result = xml
                    .child(node, "hyperlink")
                    .and_then(|h| xml.elements(h).rev().nth(1));
                if let Some(text) = result.and_then(|r| xml.child(r, "t")) {
                    numbers.push((text, id.clone()));
                }
                nodes.push(node);
            }
            if nodes.is_empty() {
                nodes.push(xml.fragment(
                    r#"<w:p><w:r><w:t>Add headings to fill this table of contents.</w:t></w:r></w:p>"#,
                )?);
            }
            // The field starts in the first entry and ends in the last. What is around it in its
            // paragraphs stays there.
            let (first, last) = (field.paras[0], field.paras[field.paras.len() - 1]);
            let tail = after_run(xml, last, field.end)?;
            let head = before_run(xml, first, field.begin)?;
            let is_text = |n: &NodeId| !runs_of(xml, *n).is_empty();
            let has_head = head.iter().any(is_text);
            let has_tail = tail.iter().any(is_text)
                || xml.path(last, &["pPr", "sectPr"]).is_some()
                || first != last && runs_of(xml, last).first() == Some(&field.end);
            let start = xml.fragment(&format!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve">{}</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r></w:p>"#,
                escape(&field.code)
            ))?;
            let end = xml.fragment(r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#)?;
            if has_tail {
                let mut rest = last;
                if has_head && first == last {
                    rest = xml.fragment("<w:p/>")?;
                    if let Some(props) = xml.child(first, "pPr") {
                        let copy = xml.clone_subtree(props)?;
                        xml.append(rest, copy);
                        xml.remove_all(props, "sectPr");
                    }
                }
                nodes.push(rest);
            }
            let at = usize::from(xml.child(nodes[0], "pPr").is_some());
            let lead = if has_head { &[][..] } else { &head[..] };
            let marks: Vec<NodeId> = lead.iter().chain(xml.children(start)).copied().collect();
            for (offset, run) in marks.into_iter().enumerate() {
                xml.insert(nodes[0], at + offset, run);
            }
            let mut place = first;
            for node in &nodes {
                xml.insert_after(place, *node);
                place = *node;
            }
            for old in field.paras {
                if nodes.contains(&old) || has_head && old == first {
                    for child in xml.children(old).to_vec() {
                        if !xml.is(child, "pPr") && !(has_head && head.contains(&child)) {
                            xml.detach(child);
                        }
                    }
                } else {
                    xml.detach(old);
                }
            }
            for item in std::iter::once(end).chain(tail) {
                xml.append(place, item);
            }
            self.name_blocks(&main);
        }
        // The entries take the same room whatever the numbers are.
        let placed = layout::lay_out(
            &self.docx,
            Options {
                pages: PageSelection { first: 0, count: 0 },
                ..Options::default()
            },
            &mut Cache::default(),
        )?;
        let xml = self.docx.xml_mut(&main);
        for (node, heading) in numbers {
            let page = placed
                .starts
                .get(&heading)
                .and_then(|p| placed.numbers.get(*p));
            if let Some(page) = page {
                xml.set_text(node, page);
            }
        }
        Ok(())
    }

    fn is_contents_title(&self, para: &Para) -> bool {
        let styles = &self.docx.formats.styles;
        para.props
            .style
            .as_deref()
            .and_then(|s| styles.get(s))
            .is_some_and(|s| s.name.to_lowercase().starts_with("toc"))
    }

    /// The name of a bookmark around a heading, added when there is none.
    fn bookmark(&mut self, part: &str, para: &Para) -> Result<String, String> {
        if let Some((name, _)) = para.bookmarks.iter().find(|b| b.0.starts_with("_Toc")) {
            return Ok(name.clone());
        }
        let name = format!("_Toc{}", para.id);
        let xml = self.docx.xml(part);
        let used = xml
            .descendants(xml.root())
            .into_iter()
            .filter(|n| xml.is(*n, "bookmarkStart"))
            .filter_map(|n| xml.attr(n, "id")?.parse::<i64>().ok())
            .max();
        let id = used.unwrap_or(0).min(1 << 30) + 1;
        let xml = self.docx.xml_mut(part);
        let start = xml.fragment(&format!(
            r#"<w:bookmarkStart w:id="{id}" w:name="{name}"/>"#
        ))?;
        let end = xml.fragment(&format!(r#"<w:bookmarkEnd w:id="{id}"/>"#))?;
        let at = usize::from(xml.child(para.node, "pPr").is_some());
        xml.insert(para.node, at, start);
        xml.append(para.node, end);
        Ok(name)
    }

    pub(super) fn set_properties(&mut self, values: &[(&str, Option<&str>)]) -> Result<(), String> {
        let part = self
            .docx
            .package
            .rels("")
            .iter()
            .find(|r| r.kind == "core-properties")
            .map(|r| r.target.clone());
        let part = match part.filter(|p| self.docx.package.has(p)) {
            Some(part) => part,
            None => {
                self.docx.package.add_part(
                    "docProps/core.xml",
                    "application/vnd.openxmlformats-package.core-properties+xml",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/>"#,
                )?;
                self.docx
                    .package
                    .relate("", "core-properties", "docProps/core.xml", false)?;
                "docProps/core.xml".into()
            }
        };
        let mut xml = self.docx.package.read_xml(&part)?;
        let root = xml.root();
        for (tag, value) in values {
            let Some(value) = value else {
                continue;
            };
            let node = match xml.child(root, tag) {
                Some(node) => node,
                None => {
                    let node = xml.fragment(&format!("<{tag}/>"))?;
                    xml.append(root, node);
                    node
                }
            };
            xml.set_text(node, value);
        }
        self.docx.package.put(&part, xml.write()?.into_bytes());
        Ok(())
    }

    /// Paragraphs of the body and its tables, for finding text.
    pub(super) fn all_paragraphs(&self) -> Vec<At> {
        let mut out = Vec::new();
        let main = &self.docx.main;
        let parts = std::iter::once(main).chain(self.docx.parts.keys().filter(|p| {
            let kind = self
                .docx
                .package
                .rels_of(main)
                .iter()
                .find(|r| r.target == **p);
            kind.is_some_and(|r| matches!(&*r.kind, "header" | "footer" | "footnotes" | "endnotes"))
        }));
        for part in parts {
            let blocks = if part == main {
                self.docx.body_blocks()
            } else {
                let xml = self.docx.xml(part);
                let inner: Vec<NodeId> = xml
                    .elements(xml.root())
                    .filter(|n| matches!(xml.tag(*n), "footnote" | "endnote"))
                    .collect();
                if inner.is_empty() {
                    self.docx.part_blocks(part)
                } else {
                    inner
                        .into_iter()
                        .flat_map(|n| self.docx.reader(part).blocks(n, None))
                        .collect()
                }
            };
            each_para(&blocks, &mut |p| {
                out.push(At {
                    part: part.clone(),
                    node: p.node,
                });
            });
        }
        out
    }
}

/// Text with `{PAGE}` and `{NUMPAGES}` as fields.
fn band_runs(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next = ["{PAGE}", "{NUMPAGES}"]
            .iter()
            .filter_map(|f| Some((rest.find(f)?, *f)))
            .min();
        let (plain, field) = match next {
            Some((at, field)) => (&rest[..at], Some(field)),
            None => (rest, None),
        };
        if !plain.is_empty() {
            out.push_str(&format!("<w:r>{}</w:r>", super::text::run_content(plain)));
        }
        rest = &rest[plain.len()..];
        if let Some(field) = field {
            let code = field.trim_matches(['{', '}']);
            out.push_str(&format!(
                r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> {code} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#
            ));
            rest = &rest[field.len()..];
        }
    }
    out
}

struct ContentsField {
    /// The paragraphs from the start of the field to its end.
    paras: Vec<NodeId>,
    /// The runs where it starts and ends.
    begin: NodeId,
    end: NodeId,
    code: String,
    levels: usize,
}

/// The content of a paragraph before a run.
fn before_run(xml: &mut Xml, para: NodeId, run: NodeId) -> Result<Vec<NodeId>, String> {
    let mut node = run;
    while let Some(parent) = xml.parent(node).filter(|p| *p != para) {
        node = split_before(xml, parent, node)?;
    }
    let before = &xml.children(para)[..xml.index_in_parent(node)];
    let content = before.iter().copied().filter(|n| !xml.is(*n, "pPr"));
    Ok(content.collect())
}

/// The content of a paragraph after a run.
fn after_run(xml: &mut Xml, para: NodeId, run: NodeId) -> Result<Vec<NodeId>, String> {
    let mut node = run;
    while let Some(parent) = xml.parent(node).filter(|p| *p != para) {
        split_after(xml, parent, node)?;
        node = parent;
    }
    Ok(xml.children_from(para, xml.index_in_parent(node) + 1))
}

/// Whether [`Editor::fill_contents`] can do what a `TOC` field asks for. Some switches, such as
/// `\c` for a table of figures, need entries that are not headings.
fn can_fill(code: &str) -> bool {
    let outside_quotes = code.split('"').step_by(2);
    outside_quotes
        .flat_map(|part| part.split('\\').skip(1))
        .all(|switch| switch.starts_with(['o', 'h', 'z', 'u', 'w', 'x']))
}

fn is_contents(code: &str) -> bool {
    let rest = code.trim_start().strip_prefix("TOC");
    rest.is_some_and(|r| !r.starts_with(char::is_alphanumeric))
}

/// A complex field whose end has not come yet.
struct OpenField {
    begin: NodeId,
    code: String,
    in_code: bool,
}

/// Finds the `TOC` fields that can be filled, and counts those that cannot.
fn contents_fields(xml: &Xml, body: NodeId) -> (Vec<ContentsField>, usize) {
    let mut out: Vec<ContentsField> = Vec::new();
    let mut left = 0;
    let mut open: Vec<OpenField> = Vec::new();
    let para = |run: NodeId| xml.ancestors(run).find(|a| xml.is(*a, "p"));
    let paras = paragraphs_in(xml, body);
    for run in paras.into_iter().flat_map(|p| runs_of(xml, p)) {
        for mark in xml.elements(run) {
            let kind = xml.attr(mark, "fldCharType");
            match (xml.tag(mark), kind.as_deref()) {
                ("fldChar", Some("begin")) => open.push(OpenField {
                    begin: run,
                    code: String::new(),
                    in_code: true,
                }),
                ("fldChar", Some("end")) => {
                    let Some(field) = open.pop().filter(|f| is_contents(&f.code)) else {
                        continue;
                    };
                    let paras = para(field.begin)
                        .zip(para(run))
                        .and_then(|(first, last)| contents_paragraphs(xml, first, last))
                        .filter(|_| can_fill(&field.code));
                    let Some(paras) = paras else {
                        left += 1;
                        continue;
                    };
                    out.push(ContentsField {
                        paras,
                        begin: field.begin,
                        end: run,
                        levels: levels(&field.code),
                        code: field.code,
                    });
                }
                ("fldChar", _) => {
                    if let Some(field) = open.last_mut() {
                        field.in_code = false;
                    }
                }
                ("instrText", _) => {
                    if let Some(field) = open.last_mut().filter(|f| f.in_code) {
                        field.code.push_str(&xml.text(mark));
                    }
                }
                _ => {}
            }
        }
    }
    (out, left)
}

/// The paragraphs of a field, unless something among them has to stay.
fn contents_paragraphs(xml: &Xml, first: NodeId, last: NodeId) -> Option<Vec<NodeId>> {
    let parent = xml.parent(first).filter(|p| xml.parent(last) == Some(*p))?;
    let range = xml.index_in_parent(first)..=xml.index_in_parent(last);
    let blocks = xml.children(parent).get(range)?;
    let replaceable = blocks.iter().all(|n| match xml.tag(*n) {
        "p" => *n == last || xml.path(*n, &["pPr", "sectPr"]).is_none(),
        "" | "proofErr" | "bookmarkStart" | "bookmarkEnd" => true,
        _ => false,
    });
    replaceable.then(|| blocks.iter().copied().filter(|n| xml.is(*n, "p")).collect())
}

/// How many heading levels a `TOC` field shows.
fn levels(code: &str) -> usize {
    code.split_once("\\o")
        .and_then(|(_, rest)| {
            rest.split('"')
                .nth(1)?
                .rsplit('-')
                .next()?
                .trim()
                .parse::<usize>()
                .ok()
        })
        .unwrap_or(3)
        .clamp(1, 9)
}
