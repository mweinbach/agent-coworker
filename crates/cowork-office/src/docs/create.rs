//! Creates new documents.

use serde::Deserialize;

use super::document::Docx;
use super::edit::{
    self, Align, BandSpec, BlockSpec, EditOptions, Edited, Editor, MAIN_NS, Op, PageSpec,
    ParaFormat, Run, TextFormat,
};
use super::look::{self, LOOKS, Look, NEW_DOCUMENT};
use super::{markdown, package};

/// A new document. Its contents are `blocks` or `markdown`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NewDocument {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    /// Shown under the title, as written.
    pub date: Option<String>,
    pub look: Option<String>,
    pub page: PageSpec,
    pub header: Option<BandSpec>,
    /// Page numbers when left out; an empty object for none.
    pub footer: Option<BandSpec>,
    pub cover: bool,
    pub table_of_contents: bool,
    pub blocks: Vec<BlockSpec>,
    pub markdown: Option<String>,
}

/// Names and descriptions of the looks to choose from.
pub fn looks() -> impl Iterator<Item = (&'static str, &'static str)> {
    LOOKS.iter().map(|l| (l.name, l.about))
}

/// Paths of the pictures a new document needs.
pub fn pictures(spec: &NewDocument) -> Vec<String> {
    let mut out = edit::block_images(&spec.blocks);
    if let Some(text) = &spec.markdown {
        out.extend(edit::block_images(&markdown::blocks(text)));
    }
    out
}

fn heading_text(block: &BlockSpec) -> Option<(usize, String)> {
    match block {
        BlockSpec::Heading { text, runs, level } => {
            let runs: String = runs.iter().map(|r| r.text.as_str()).collect();
            Some((*level, text.clone().unwrap_or(runs)))
        }
        _ => None,
    }
}

/// Uses a lone first-level heading at the top as the title, since that is what Markdown means by
/// it, and moves the headings below it up a level.
fn take_title(blocks: &mut Vec<BlockSpec>, title: &mut Option<String>) {
    let Some((1, first)) = blocks.first().and_then(heading_text) else {
        return;
    };
    let same = title.as_ref().is_some_and(|t| t.trim() == first.trim());
    if title.is_some() && !same {
        return;
    }
    let others = blocks[1..]
        .iter()
        .filter_map(heading_text)
        .any(|h| h.0 == 1);
    if others && !same {
        return;
    }
    *title = Some(first);
    blocks.remove(0);
    if !others {
        for block in blocks {
            if let BlockSpec::Heading { level, .. } = block {
                *level = level.saturating_sub(1).max(1);
            }
        }
    }
}

pub fn create(spec: &NewDocument, options: EditOptions) -> Result<Edited, String> {
    let look = look::find(spec.look.as_deref().unwrap_or("modern"))?;
    let mut content = match (&spec.markdown, spec.blocks.is_empty()) {
        (Some(text), true) => markdown::blocks(text),
        (None, false) => spec.blocks.clone(),
        (None, true) if spec.title.is_some() => Vec::new(),
        _ => return Err("Pass either \"blocks\" or \"markdown\".".into()),
    };
    let mut title = spec.title.clone().filter(|t| !t.trim().is_empty());
    take_title(&mut content, &mut title);
    let mut blocks = Vec::new();
    front(spec, title.as_deref(), look, &mut blocks);
    if spec.table_of_contents {
        blocks.push(BlockSpec::TableOfContents {
            title: None,
            levels: None,
        });
        if spec.cover {
            blocks.push(BlockSpec::PageBreak {});
        }
    }
    blocks.extend(content);

    let mut editor = Editor::new(
        Docx::open(&skeleton(look)?)?,
        EditOptions {
            track: Some(false),
            ..options
        },
    );
    let placeholder = editor.docx.body_blocks()[0].id().to_owned();
    let mut outcomes = Vec::new();
    let mut run = |op: Op| -> Result<(), String> {
        outcomes.push(editor.run(&op)?);
        Ok(())
    };
    run(Op::PageSetup {
        section: None,
        page: spec.page.clone(),
    })?;
    if !blocks.is_empty() {
        run(Op::Insert {
            after: None,
            before: Some(placeholder.clone()),
            at: None,
            blocks,
            markdown: None,
        })?;
        run(Op::Delete {
            block: placeholder,
            to: None,
        })?;
    }
    if let Some(header) = spec.header.as_ref().filter(|h| **h != BandSpec::default()) {
        run(Op::SetHeader {
            section: None,
            pages: None,
            content: Some(header.clone()),
        })?;
    }
    let numbers = BandSpec {
        right: Some("{PAGE}".into()),
        ..BandSpec::default()
    };
    let footer = spec.footer.as_ref().unwrap_or(&numbers);
    if *footer != BandSpec::default() {
        run(Op::SetFooter {
            section: None,
            pages: None,
            content: Some(footer.clone()),
        })?;
    }
    if spec.cover {
        // An empty first-page footer keeps the cover clear.
        run(Op::SetFooter {
            section: Some(1),
            pages: Some("first".into()),
            content: Some(BandSpec {
                left: Some(String::new()),
                ..BandSpec::default()
            }),
        })?;
    }
    run(Op::SetProperties {
        title: title.clone(),
        author: spec.author.clone(),
        subject: spec.subtitle.clone(),
        keywords: None,
    })?;
    editor.finish()?;
    let bytes = editor.docx.save()?;
    let docx = Docx::open(&bytes)?;
    Ok(Edited {
        bytes,
        outcomes,
        notes: editor.notes.into_iter().collect(),
        docx,
    })
}

/// The title block, on a page of its own for a cover.
fn front(spec: &NewDocument, title: Option<&str>, look: &Look, out: &mut Vec<BlockSpec>) {
    let line = |text: &str, style: Option<&str>, size: Option<f32>, format: ParaFormat| {
        BlockSpec::Paragraph {
            text: None,
            runs: vec![Run {
                text: text.to_owned(),
                format: TextFormat {
                    size,
                    ..TextFormat::default()
                },
            }],
            style: style.map(str::to_owned),
            paragraph_format: format,
        }
    };
    let byline: Vec<&str> = [&spec.author, &spec.date]
        .into_iter()
        .flatten()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    let byline = byline.join("  \u{b7}  ");
    let above = if spec.cover { 190.0 } else { 0.0 };
    if let Some(title) = title {
        out.push(line(
            title,
            Some("Title"),
            spec.cover.then_some(look.title_size * 1.35),
            ParaFormat {
                space_before: (above > 0.0).then_some(above),
                space_after: (spec.subtitle.is_none() && byline.is_empty()).then_some(16.0),
                ..ParaFormat::default()
            },
        ));
    }
    if let Some(subtitle) = spec.subtitle.as_deref().filter(|t| !t.trim().is_empty()) {
        out.push(line(
            subtitle,
            Some("Subtitle"),
            None,
            ParaFormat {
                space_after: (!byline.is_empty()).then_some(6.0),
                ..ParaFormat::default()
            },
        ));
    }
    if !byline.is_empty() {
        out.push(line(
            &byline,
            Some("Caption"),
            Some(look.size),
            ParaFormat {
                align: Some(Align::Left),
                space_before: Some(0.0),
                space_after: Some(20.0),
                ..ParaFormat::default()
            },
        ));
    }
    if spec.cover && !out.is_empty() {
        out.push(BlockSpec::PageBreak {});
    }
}

/// An empty document with a look's styles.
fn skeleton(look: &Look) -> Result<Vec<u8>, String> {
    const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    const WORD: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let styles: String = NEW_DOCUMENT
        .iter()
        .filter_map(|key| look.style(key))
        .collect();
    let styles = format!(
        "{HEAD}<w:styles {MAIN_NS}>{}{styles}</w:styles>",
        look.defaults()
    );
    let types = format!(
        r#"{HEAD}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{WORD}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{WORD}.styles+xml"/><Override PartName="/word/settings.xml" ContentType="{WORD}.settings+xml"/><Override PartName="/word/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>"#
    );
    let rel = package::REL;
    let rels = |items: &[(&str, &str)]| {
        let items: String = items
            .iter()
            .enumerate()
            .map(|(i, (kind, target))| {
                format!(
                    r#"<Relationship Id="rId{}" Type="{rel}/{kind}" Target="{target}"/>"#,
                    i + 1
                )
            })
            .collect();
        format!(
            r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let document = format!(
        r#"{HEAD}<w:document {MAIN_NS} xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" mc:Ignorable="w14"><w:body><w:p/><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#
    );
    let settings = format!(
        r#"{HEAD}<w:settings {MAIN_NS}><w:defaultTabStop w:val="720"/><w:characterSpacingControl w:val="doNotCompress"/><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#
    );
    package::build(&[
        ("[Content_Types].xml", &types),
        (
            "_rels/.rels",
            &rels(&[("officeDocument", "word/document.xml")]),
        ),
        ("word/document.xml", &document),
        (
            "word/_rels/document.xml.rels",
            &rels(&[
                ("styles", "styles.xml"),
                ("settings", "settings.xml"),
                ("theme", "theme/theme1.xml"),
            ]),
        ),
        ("word/styles.xml", &styles),
        ("word/settings.xml", &settings),
        ("word/theme/theme1.xml", &look.theme()),
    ])
}
