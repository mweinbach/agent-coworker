//! Turns Markdown into document blocks.

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::edit::{Align, BlockSpec, CellSpec, ListItem, ParaFormat, Run, TextFormat};

/// Lists inside lists past this depth stay at this depth.
const MAX_LEVEL: usize = 8;

#[derive(Default)]
struct Reader {
    out: Vec<BlockSpec>,
    runs: Vec<Run>,
    /// Formatting of the text being read, innermost last.
    formats: Vec<TextFormat>,
    lists: Vec<(bool, Option<i64>)>,
    items: Vec<ListItem>,
    quote: usize,
    code: Option<String>,
    image: Option<(String, String)>,
    table: Option<(Vec<Alignment>, Vec<Vec<CellSpec>>)>,
    heading: Option<usize>,
}

impl Reader {
    fn format(&self) -> TextFormat {
        self.formats.last().cloned().unwrap_or_default()
    }

    fn push_format(&mut self, change: impl FnOnce(&mut TextFormat)) {
        let mut format = self.format();
        change(&mut format);
        self.formats.push(format);
    }

    fn text(&mut self, text: &str) {
        if let Some(code) = &mut self.code {
            code.push_str(text);
            return;
        }
        if let Some((_, alt)) = &mut self.image {
            alt.push_str(text);
            return;
        }
        let format = self.format();
        match self.runs.last_mut() {
            Some(last) if last.format == format => last.text.push_str(text),
            _ => self.runs.push(Run {
                text: text.to_owned(),
                format,
            }),
        }
    }

    /// Ends the text collected so far as a paragraph of its kind.
    fn end_text(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        if let Some(last) = runs.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        runs.retain(|r| !r.text.is_empty());
        if runs.is_empty() {
            return;
        }
        if !self.lists.is_empty() {
            self.items.push(ListItem {
                runs,
                level: (self.lists.len() - 1).min(MAX_LEVEL),
            });
        } else if self.quote > 0 {
            self.out.push(BlockSpec::Quote { text: None, runs });
        } else {
            self.out.push(BlockSpec::Paragraph {
                text: None,
                runs,
                style: None,
                paragraph_format: ParaFormat::default(),
            });
        }
    }

    /// Ends a list. A list of the other kind inside it becomes a list of its own.
    fn flush_list(&mut self) {
        let items = std::mem::take(&mut self.items);
        if items.is_empty() {
            return;
        }
        let (ordered, start) = self.lists.last().copied().unwrap_or((false, None));
        self.out.push(BlockSpec::List {
            ordered,
            items,
            start,
        });
        if let Some(list) = self.lists.last_mut() {
            // What follows goes on counting.
            list.1 = None;
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text),
            Event::Code(text) => {
                self.push_format(|f| f.code = Some(true));
                self.text(&text);
                self.formats.pop();
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => self.out.push(BlockSpec::Divider {}),
            Event::TaskListMarker(done) => {
                self.text(if done { "\u{2612} " } else { "\u{2610} " });
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                let tag = html.trim().to_ascii_lowercase();
                if tag.starts_with("<br") {
                    self.text("\n");
                }
            }
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
            }
            Tag::BlockQuote(_) => {
                self.end_text();
                self.quote += 1;
            }
            Tag::CodeBlock(_) => {
                self.end_text();
                self.flush_list();
                self.code = Some(String::new());
            }
            Tag::List(start) => {
                self.end_text();
                let ordered = start.is_some();
                if self.lists.last().is_some_and(|l| l.0 != ordered) {
                    self.flush_list();
                }
                self.lists
                    .push((ordered, start.map(|s| s.min(32_767) as i64)));
            }
            Tag::Emphasis => self.push_format(|f| f.italic = Some(true)),
            Tag::Strong => self.push_format(|f| f.bold = Some(true)),
            Tag::Strikethrough => self.push_format(|f| f.strike = Some(true)),
            Tag::Link { dest_url, .. } => {
                let scheme = dest_url.split_once(':').map(|s| s.0.to_ascii_lowercase());
                let known = dest_url.starts_with('#')
                    || matches!(scheme.as_deref(), Some("http" | "https" | "mailto" | "tel"));
                // A link to a local file means nothing in another place, so only its text stays.
                self.push_format(|f| {
                    f.link = known.then(|| dest_url.to_string()).or(f.link.take())
                });
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((dest_url.to_string(), String::new()));
            }
            Tag::Table(align) => {
                self.end_text();
                self.table = Some((align, Vec::new()));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.1.push(Vec::new());
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Item => self.end_text(),
            TagEnd::Heading(_) => {
                let runs = std::mem::take(&mut self.runs);
                let level = self.heading.take().unwrap_or(1);
                if !runs.is_empty() {
                    self.out.push(BlockSpec::Heading {
                        text: None,
                        runs,
                        level,
                    });
                }
            }
            TagEnd::BlockQuote(_) => {
                self.end_text();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                if let Some(text) = self.code.take() {
                    self.out.push(BlockSpec::Code {
                        text: text.trim_end().to_owned(),
                    });
                }
            }
            TagEnd::List(_) => {
                self.end_text();
                let ended = self.lists.last().copied();
                let outer = self.lists.len().checked_sub(2).map(|i| self.lists[i]);
                if outer.is_none() || outer.map(|o| o.0) != ended.map(|e| e.0) {
                    self.flush_list();
                }
                self.lists.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
                self.formats.pop();
            }
            TagEnd::Image => {
                if let Some((path, alt)) = self.image.take() {
                    self.end_text();
                    self.out.push(BlockSpec::Image {
                        path,
                        width: None,
                        height: None,
                        alt: Some(alt).filter(|a| !a.is_empty()),
                        align: None,
                        caption: None,
                    });
                }
            }
            TagEnd::TableCell => {
                let runs = std::mem::take(&mut self.runs);
                if let Some(row) = self.table.as_mut().and_then(|t| t.1.last_mut()) {
                    row.push(CellSpec {
                        runs,
                        columns: 1,
                        rows: 1,
                        ..CellSpec::default()
                    });
                }
            }
            TagEnd::Table => {
                if let Some((align, rows)) = self.table.take() {
                    let align: Vec<Align> = if align.iter().all(|a| *a == Alignment::None) {
                        Vec::new()
                    } else {
                        align
                            .iter()
                            .map(|a| match a {
                                Alignment::Right => Align::Right,
                                Alignment::Center => Align::Center,
                                _ => Align::Left,
                            })
                            .collect()
                    };
                    self.out.push(BlockSpec::Table {
                        rows,
                        header: true,
                        widths: Vec::new(),
                        column_align: align,
                        style: None,
                        caption: None,
                    });
                }
            }
            _ => {}
        }
    }
}

/// Reads CommonMark with tables, strikethrough, and task lists.
pub fn blocks(text: &str) -> Vec<BlockSpec> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut reader = Reader::default();
    for event in Parser::new_ext(text, options) {
        reader.event(event);
    }
    reader.end_text();
    reader.flush_list();
    reader.out
}
