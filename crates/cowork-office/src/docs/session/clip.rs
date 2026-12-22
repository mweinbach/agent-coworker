//! Copying inside a document, which keeps the look of the text. Other apps get plain text.

use std::ops::Range;

use super::super::content::{Para, Piece};
use super::super::edit::{ListKind, Op, ParaFormat, TextFormat};
use super::super::look::hex;
use super::super::props::{HIGHLIGHTS, RunProps, VertAlign};
use super::{Session, chars, look::is_text};

/// Longer copies paste as plain text, so that a paste never takes long.
const MAX_LINES: usize = 500;

/// Text copied from a document, with its formatting.
#[derive(Debug, Clone)]
pub struct Clip {
    text: String,
    lines: Vec<Line>,
}

#[derive(Debug, Clone)]
struct Line {
    text: String,
    /// What differs from the rest of the paragraph, by byte range.
    marks: Vec<(Range<usize>, TextFormat)>,
    /// The style and the list of a paragraph that was copied whole.
    whole: Option<(String, Option<(ListKind, usize)>)>,
}

impl Clip {
    /// What another app gets.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// What makes this text look different from its paragraph.
fn difference(piece: &Piece, base: &RunProps) -> TextFormat {
    let p = &*piece.props;
    let flag = |has: Option<bool>, base: Option<bool>| {
        let has = has == Some(true);
        (has != (base == Some(true))).then_some(has)
    };
    let raised =
        |at: VertAlign| (p.vert_align == Some(at) && base.vert_align != Some(at)).then_some(true);
    TextFormat {
        bold: flag(p.bold, base.bold),
        italic: flag(p.italic, base.italic),
        underline: flag(p.underline, base.underline).filter(|_| piece.link.is_none()),
        strike: flag(p.strike, base.strike),
        superscript: raised(VertAlign::Super),
        subscript: raised(VertAlign::Sub),
        color: p
            .color
            .flatten()
            .filter(|c| base.color.flatten() != Some(*c) && piece.link.is_none())
            .map(hex),
        highlight: p.highlight.flatten().and_then(|color| {
            let known = HIGHLIGHTS.iter().find(|(_, c)| *c == color)?;
            Some(known.0.to_owned())
        }),
        font: p.font.clone().filter(|_| p.font != base.font),
        size: p.size.filter(|_| p.size != base.size),
        link: piece.link.as_deref().map(str::to_owned),
        ..TextFormat::default()
    }
}

impl Session {
    fn copied_line(&self, para: &Para, start: usize, end: usize) -> Line {
        let mut line = Line {
            text: String::new(),
            marks: Vec::new(),
            whole: None,
        };
        for piece in para.pieces.iter().filter(|p| is_text(p)) {
            let (from, to) = (piece.start.max(start), piece.end.min(end));
            let Some(text) = para.text.get(from..to).filter(|t| !t.is_empty()) else {
                continue;
            };
            let at = line.text.len();
            line.text.push_str(text);
            let range = at..line.text.len();
            let format = difference(piece, &para.mark);
            if format == TextFormat::default() {
                continue;
            }
            match line.marks.last_mut() {
                Some((last, same)) if last.end == at && *same == format => last.end = range.end,
                _ => line.marks.push((range, format)),
            }
        }
        if start == 0 && end == para.text.len() && end > 0 {
            let styles = &self.docx().formats.styles;
            let style = para.props.style.as_deref().and_then(|id| styles.get(id));
            let list = para.label.as_ref().map(|label| {
                let kind = if label.bullet {
                    ListKind::Bullet
                } else {
                    ListKind::Number
                };
                (kind, para.props.num_level.unwrap_or(0))
            });
            line.whole = Some((
                style.map_or_else(|| "Normal".into(), |s| s.name.clone()),
                list,
            ));
        }
        line
    }

    /// The selection, to paste again with [`Session::paste`].
    pub fn copy(&self) -> Option<Clip> {
        if !self.has_selection() {
            return None;
        }
        let ranges = self.selected();
        let lines = if ranges.len() > MAX_LINES {
            Vec::new()
        } else {
            ranges
                .iter()
                .filter_map(|(id, start, end)| Some(self.copied_line(self.para(id)?, *start, *end)))
                .collect()
        };
        Some(Clip {
            text: self.selected_text(),
            lines,
        })
    }

    /// Puts copied text in, with its bold words, colors, and links. Paragraphs that were copied
    /// whole keep their style and list where they don't join other text.
    pub fn paste(&mut self, clip: &Clip) -> Result<(), String> {
        let formatted = |l: &Line| !l.marks.is_empty() || l.whole.is_some();
        if !clip.lines.iter().any(formatted) {
            return self.insert(&clip.text);
        }
        self.change(None, |s| {
            s.remove_selection()?;
            s.pending = None;
            let mut placed = Vec::with_capacity(clip.lines.len());
            for (i, line) in clip.lines.iter().enumerate() {
                if i > 0 {
                    s.split()?;
                }
                let from = s.focus.offset;
                if !line.text.is_empty() {
                    s.put(&line.text)?;
                }
                placed.push((s.focus.block.clone(), from));
            }
            for (line, (block, from)) in clip.lines.iter().zip(placed) {
                let at = s.editor.find_para(&block)?;
                let text = s.editor.para(&at).text;
                if let Some((style, list)) = &line.whole
                    && text == line.text
                {
                    s.run(&Op::FormatParagraph {
                        block: block.clone(),
                        to: None,
                        paragraph_format: ParaFormat {
                            style: Some(style.clone()),
                            ..ParaFormat::default()
                        },
                    })?;
                    if let Some((kind, level)) = list {
                        s.list_op(&block, *kind, Some(*level))?;
                    }
                }
                for (range, format) in &line.marks {
                    s.run(&Op::FormatText {
                        block: block.clone(),
                        to: None,
                        find: None,
                        start: Some(chars(&text, from + range.start)),
                        end: Some(chars(&text, from + range.end)),
                        text_format: format.clone(),
                    })?;
                }
            }
            Ok(())
        })
    }
}
