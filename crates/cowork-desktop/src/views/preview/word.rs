//! Extract a bounded, read-only Word preview without launching Office.
//! Resolve embedded images strictly inside the ZIP. External relationships,
//! macros, embedded objects, tracked deletions and field code never run.
use std::collections::HashMap;
use std::io::{Cursor, Read};

use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node, ParsingOptions};
use zip::ZipArchive;

use super::documents::WordImages;
use crate::views::chat::attachments::shared_image_cache;

type Package = ZipArchive<Cursor<Vec<u8>>>;
const MAX_XML: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 512 * 1024;
const MAX_MEDIA: usize = 8 * 1024 * 1024;
const MAX_IMAGES: usize = 20;
const MAX_ANCHOR_DEPTH: usize = 64;
const MAX_ANCHORS_PER_PARAGRAPH: usize = 32;
const MAX_TOTAL_ANCHORS: usize = 256;

fn read_part(archive: &mut Package, name: &str, limit: usize) -> Result<Vec<u8>> {
    let file = archive
        .by_name(name)
        .with_context(|| format!("Missing document part {name}."))?;
    ensure!(
        file.is_file() && file.size() <= limit as u64,
        "Document part is too large."
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "Document part is too large.");
    Ok(bytes)
}

fn xml(data: &[u8]) -> Result<Document<'_>> {
    Ok(Document::parse_with_options(
        std::str::from_utf8(data)?,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 250_000,
            ..Default::default()
        },
    )?)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

// Relationship IDs are scoped to an individual document, header or footer.
fn targets(package: &mut Package, part: &str) -> HashMap<String, String> {
    let Some(name) = part.strip_prefix("word/") else {
        return HashMap::new();
    };
    let rels = format!("word/_rels/{name}.rels");
    let Ok(bytes) = read_part(package, &rels, 512 * 1024) else {
        return HashMap::new();
    };
    let Ok(doc) = xml(&bytes) else {
        return HashMap::new();
    };
    doc.descendants()
        .filter(|n| n.has_tag_name("Relationship"))
        .filter_map(|rel| {
            if rel
                .attribute("TargetMode")
                .is_some_and(|mode| mode != "Internal")
            {
                return None;
            }
            let target = rel.attribute("Target")?;
            let relative = target.strip_prefix("/word/").unwrap_or(target);
            let kind = rel.attribute("Type")?.rsplit('/').next()?;
            if matches!(kind, "header" | "footer") {
                let number = relative.strip_prefix(kind)?.strip_suffix(".xml")?;
                return number.bytes().all(|b| b.is_ascii_digit()).then(|| {
                    (
                        rel.attribute("Id").unwrap_or_default().to_owned(),
                        format!("word/{relative}"),
                    )
                });
            }
            if kind != "image" {
                return None;
            }
            let name = relative.strip_prefix("media/")?;
            if name.contains(['/', '\\']) || name == "." || name == ".." {
                return None;
            }
            let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
            if !matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"
            ) {
                return None;
            }
            Some((
                rel.attribute("Id")?.to_string(),
                format!("word/media/{name}"),
            ))
        })
        .take(1024)
        .collect()
}

#[derive(Default)]
struct Pictures {
    targets: HashMap<String, String>,
    keys: HashMap<String, String>,
}

impl Pictures {
    fn insert(&mut self, id: &str) -> Option<&str> {
        let target = self.targets.get(id)?;
        let index = self.keys.len();
        if !target.starts_with("word/media/")
            || (index >= MAX_IMAGES && !self.keys.contains_key(target))
        {
            return None;
        }
        Some(
            self.keys
                .entry(target.clone())
                .or_insert_with(|| format!("word-image-{index}")),
        )
    }
}

// Escape Markdown syntax in document text instead of interpreting it as
// author-provided links, commands, headings or additional images.
fn literal(out: &mut String, text: &str) {
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '[' | ']' | '*' | '_' | '`' | '|' | '<' | '>' | '~' | '#' | '&' | '!' | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
}

fn property(node: Node<'_, '_>, name: &str) -> bool {
    node.children()
        .filter(|n| n.has_tag_name("rPr"))
        .flat_map(|n| n.children())
        .any(|n| n.has_tag_name(name) && !matches!(attr(n, "val"), Some("0" | "false" | "off")))
}

fn paragraph(node: Node<'_, '_>, table: bool, images: &mut Pictures) -> String {
    let mut out = String::new();
    if !table && let Some(props) = node.children().find(|n| n.has_tag_name("pPr")) {
        let style = props
            .children()
            .find(|n| n.has_tag_name("pStyle"))
            .and_then(|n| attr(n, "val"))
            .unwrap_or_default()
            .to_ascii_lowercase()
            .replace(' ', "");
        if style == "title" || style == "heading1" {
            out.push_str("# ");
        } else if style == "subtitle" || style == "heading2" {
            out.push_str("## ");
        } else if style.starts_with("heading") {
            out.push_str("### ");
        } else if style.starts_with("listbullet")
            || props.children().any(|n| n.has_tag_name("numPr"))
        {
            out.push_str("- ");
        } else if style == "quote" {
            out.push_str("> ");
        }
    }
    for run in node.descendants().filter(|n| n.has_tag_name("r")) {
        if run
            .ancestors()
            .take_while(|n| *n != node)
            .any(|n| n.has_tag_name("del"))
        {
            continue;
        }
        let style = match (property(run, "b"), property(run, "i")) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            _ => "",
        };
        for child in run.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "t" => {
                    let text = child.text().unwrap_or_default();
                    if style.is_empty() || text.trim().is_empty() {
                        literal(&mut out, text);
                    } else {
                        out.push_str(&text[..text.len() - text.trim_start().len()]);
                        out.push_str(style);
                        literal(&mut out, text.trim());
                        out.push_str(style);
                        out.push_str(&text[text.trim_end().len()..]);
                    }
                }
                "tab" => out.push_str("    "),
                "br" | "cr" => out.push_str(if table { " " } else { "  \n" }),
                "drawing" | "pict" => {
                    if let Some(id) = child.descendants().find_map(|n| attr(n, "embed")) {
                        if let Some(key) = images.insert(id) {
                            out.push_str(&format!("![Embedded picture]({key})"));
                        } else {
                            out.push_str("[Picture omitted]");
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn table(node: Node<'_, '_>, out: &mut String, images: &mut Pictures) {
    for (index, row) in node.children().filter(|n| n.has_tag_name("tr")).enumerate() {
        let mut count = 0;
        out.push('|');
        for cell in row.children().filter(|n| n.has_tag_name("tc")) {
            count += 1;
            for p in cell.children().filter(|n| n.has_tag_name("p")) {
                out.push(' ');
                out.push_str(&paragraph(p, true, images));
                if out.len() > MAX_TEXT {
                    return;
                }
            }
            out.push_str(" |");
        }
        out.push('\n');
        if index == 0 {
            out.push('|');
            out.push_str(&" --- |".repeat(count));
            out.push('\n');
        }
    }
}

fn append_blocks(body: Node<'_, '_>, content: &mut String, embedded: &mut Pictures) -> bool {
    for block in body.children().filter(Node::is_element) {
        let start = content.len();
        match block.tag_name().name() {
            "p" => content.push_str(&paragraph(block, false, embedded)),
            "tbl" => table(block, content, embedded),
            _ => continue,
        }
        content.push_str("\n\n");
        if content.len() > MAX_TEXT {
            let end = if start > 0 {
                start
            } else {
                content.floor_char_boundary(MAX_TEXT)
            };
            content.truncate(end);
            return true;
        }
    }
    false
}

// Show the first referenced header and footer once in the continuous preview.
// Optional parts can be missing or malformed without hiding the main document.
fn append_section(
    package: &mut Package,
    part: Option<&str>,
    content: &mut String,
    embedded: &mut Pictures,
) -> bool {
    let Some(part) = part else { return false };
    let Ok(bytes) = read_part(package, part, 512 * 1024) else {
        return false;
    };
    let Ok(doc) = xml(&bytes) else { return false };
    embedded.targets = targets(package, part);
    let mut section = String::new();
    let truncated = append_blocks(doc.root_element(), &mut section, embedded);
    if section.trim().is_empty() || truncated {
        return false;
    }
    if content.len() + section.len() + 6 > MAX_TEXT {
        return true;
    }
    if part.starts_with("word/header") {
        content.push_str(&section);
        content.push_str("---\n\n");
    } else {
        content.push_str("---\n\n");
        content.push_str(&section);
    }
    false
}

fn collect_paragraph_anchors(
    body: Node<'_, '_>,
    main: &HashMap<String, String>,
) -> HashMap<String, Vec<String>> {
    let body_ns = body.tag_name().namespace();
    let mut anchors: HashMap<String, Vec<String>> = HashMap::new();
    let mut p_stack: Vec<usize> = Vec::new();
    let mut next_p_idx: usize = 0;
    let mut total_anchors: usize = 0;
    let mut stack: Vec<(Node<'_, '_>, usize, bool)> = vec![(body, 0, false)];

    while let Some((node, depth, entered)) = stack.pop() {
        let is_para = node.has_tag_name("p") && node.tag_name().namespace() == body_ns;
        if entered {
            if is_para {
                p_stack.pop();
            }
            continue;
        }
        if total_anchors >= MAX_TOTAL_ANCHORS {
            break;
        }
        if is_para {
            let idx = next_p_idx;
            next_p_idx += 1;
            p_stack.push(idx);
            stack.push((node, depth, true));
        }
        if let Some(&enclosing_idx) = p_stack.last()
            && let Some(id) = attr(node, "embed")
            && let Some(target) = main.get(id).filter(|t| t.starts_with("word/media/"))
        {
            let list = anchors.entry(format!("w0-{enclosing_idx}")).or_default();
            if list.len() < MAX_ANCHORS_PER_PARAGRAPH {
                list.push(target.clone());
                total_anchors += 1;
            }
        }
        if depth >= MAX_ANCHOR_DEPTH {
            continue;
        }
        let start = stack.len();
        for child in node.children().filter(Node::is_element) {
            stack.push((child, depth + 1, false));
        }
        stack[start..].reverse();
    }
    anchors
}

pub(crate) fn decode_docx(bytes: Vec<u8>) -> Result<(String, WordImages, bool)> {
    let mut package = ZipArchive::new(Cursor::new(bytes)).context("Invalid Word archive.")?;
    ensure!(package.len() <= 4096, "Too many parts in this archive.");
    let xml_bytes = read_part(&mut package, "word/document.xml", MAX_XML)?;
    let doc = xml(&xml_bytes).context("Invalid Word document content.")?;
    let body = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("body"))
        .context("Missing Word document body.")?;
    let mut content = String::new();
    let mut embedded = Pictures::default();
    let main = targets(&mut package, "word/document.xml");
    let section = |kind: &str| {
        let tag = format!("{kind}Reference");
        let prefix = format!("word/{kind}");
        body.descendants()
            .filter(|n| n.has_tag_name(tag.as_str()))
            .find_map(|n| {
                main.get(attr(n, "id")?)
                    .filter(|name| name.starts_with(&prefix))
                    .cloned()
            })
    };
    let header = section("header");
    let footer = section("footer");
    append_section(&mut package, header.as_deref(), &mut content, &mut embedded);
    // IDs follow the source paragraph order used by the Office editing RPC.
    // Keep only keys into the already bounded and decoded preview image cache.
    let mut anchors = collect_paragraph_anchors(body, &main);
    embedded.targets = main;
    let truncated = append_blocks(body, &mut content, &mut embedded)
        || append_section(&mut package, footer.as_deref(), &mut content, &mut embedded);
    if content.trim().is_empty() {
        content.push_str("This document is empty. Choose Edit to start writing.");
    }
    let mut budget = MAX_MEDIA;
    let mut pictures = HashMap::new();
    let mut pixels = 0u64;
    for list in anchors.values_mut() {
        *list = list
            .iter()
            .filter_map(|target| embedded.keys.get(target).cloned())
            .collect();
    }
    for (target, key) in embedded.keys {
        let Ok(data) = read_part(&mut package, &target, budget) else {
            continue;
        };
        budget -= data.len();
        let img = shared_image_cache().load_scaled(data, 720., 1.5);
        if img.wait().is_err() {
            continue;
        }
        if let Some([w, h]) = img.size() {
            pixels += u64::from(w) * u64::from(h);
            if pixels > 12_000_000 {
                break;
            }
            pictures.insert(key, img);
        }
    }
    Ok((content, WordImages::new(pictures, anchors), truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media_map() -> HashMap<String, String> {
        HashMap::from([
            ("rImg".to_string(), "word/media/pic.png".to_string()),
            ("rHdr".to_string(), "word/header1.xml".to_string()),
        ])
    }

    #[test]
    fn collect_paragraph_anchors_uses_nearest_paragraph_and_ignores_non_media() {
        let raw = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
            <w:body>
                <w:p>
                    <w:p>
                        <w:r><w:drawing><w:blip r:embed="rImg"/><w:blip r:embed="rHdr"/></w:drawing></w:r>
                    </w:p>
                </w:p>
                <w:p><w:r><w:blip r:embed="rImg"/></w:r></w:p>
            </w:body>
        </w:document>"#;
        let doc = xml(raw.as_bytes()).unwrap();
        let body = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name("body"))
            .unwrap();
        let anchors = collect_paragraph_anchors(body, &media_map());
        assert!(!anchors.contains_key("w0-0"));
        assert_eq!(
            anchors.get("w0-1").map(Vec::as_slice),
            Some(&["word/media/pic.png".to_string()][..])
        );
        assert_eq!(
            anchors.get("w0-2").map(Vec::as_slice),
            Some(&["word/media/pic.png".to_string()][..])
        );
    }

    #[test]
    fn collect_paragraph_anchors_caps_depth_per_paragraph_and_total() {
        let main = media_map();

        let depth = MAX_ANCHOR_DEPTH + 10;
        let mut deep = String::from(
            r#"<w:body xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
        );
        for _ in 0..depth {
            deep.push_str("<w:p>");
        }
        deep.push_str(r#"<w:blip r:embed="rImg"/>"#);
        for _ in 0..depth {
            deep.push_str("</w:p>");
        }
        deep.push_str("</w:body>");
        let deep_doc = xml(deep.as_bytes()).unwrap();
        assert!(collect_paragraph_anchors(deep_doc.root_element(), &main).is_empty());

        let mut wide = String::from(
            r#"<w:body xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
        );
        for _ in 0..20 {
            wide.push_str("<w:p>");
            for _ in 0..(MAX_ANCHORS_PER_PARAGRAPH + 8) {
                wide.push_str(r#"<w:blip r:embed="rImg"/>"#);
            }
            wide.push_str("</w:p>");
        }
        wide.push_str("</w:body>");
        let wide_doc = xml(wide.as_bytes()).unwrap();
        let wide_anchors = collect_paragraph_anchors(wide_doc.root_element(), &main);
        let total: usize = wide_anchors.values().map(Vec::len).sum();
        assert!(
            wide_anchors
                .values()
                .all(|v| v.len() <= MAX_ANCHORS_PER_PARAGRAPH)
        );
        assert_eq!(total, MAX_TOTAL_ANCHORS);
    }
}
