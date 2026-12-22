//! Typing: text edited in place keeps the formatting of every character that stays.

use std::ops::Range;

use serde_json::Value;

use super::words::{ParagraphFormat, RunFormat, body_of, format_paragraph, visit_range};
use super::{Args, Editor, Files};
use crate::slides::deck::Deck;
use crate::slides::words::{WordsOf, piece_text};
use crate::slides::xml::Element;

/// Where a typed character takes its look from: a place in the text before typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    /// In bytes, like every range of [`Words`](crate::slides::Words).
    pub at: usize,
    /// Whether it is that very character, rather than a new one beside it.
    pub is_old: bool,
}

fn place<'a>(shape: &'a mut Element, of: &WordsOf) -> Result<&'a mut Element, String> {
    let Some((row, column)) = of.cell else {
        return body_of(shape);
    };
    let missing = || {
        format!(
            "The table has no cell at row {}, column {}.",
            row + 1,
            column + 1
        )
    };
    let cell = shape
        .path_mut(&["graphic", "graphicData", "tbl"])
        .ok_or("This shape is not a table.")?
        .elements_mut()
        .filter(|e| e.is("tr"))
        .nth(row)
        .ok_or_else(missing)?
        .elements_mut()
        .filter(|e| e.is("tc"))
        .nth(column)
        .ok_or_else(missing)?;
    if cell.child("txBody").is_none() {
        let mut body = Element::new("a:txBody");
        body.push(Element::new("a:bodyPr"));
        body.push(Element::new("a:lstStyle"));
        body.push(Element::new("a:p"));
        cell.insert_after(&[], body);
    }
    cell.child_mut("txBody").ok_or_else(missing)
}

struct Piece {
    range: Range<usize>,
    element: Element,
}

struct Paragraph {
    range: Range<usize>,
    properties: Option<Element>,
    end: Option<Element>,
    pieces: Vec<Piece>,
}

fn read(body: &Element) -> Result<Vec<Paragraph>, String> {
    let mut out: Vec<Paragraph> = Vec::new();
    let mut at = 0;
    for p in body.named("p") {
        if !out.is_empty() {
            at += 1;
        }
        let from = at;
        let mut pieces = Vec::new();
        for e in p.elements() {
            match piece_text(e) {
                Some(text) => {
                    pieces.push(Piece {
                        range: at..at + text.len(),
                        element: e.clone(),
                    });
                    at += text.len();
                }
                None if matches!(e.local(), "pPr" | "endParaRPr") => {}
                None => {
                    return Err(
                        "This text holds an equation or another object, so it cannot be edited here."
                            .into(),
                    );
                }
            }
        }
        out.push(Paragraph {
            range: from..at,
            properties: p.child("pPr").cloned(),
            end: p.child("endParaRPr").cloned(),
            pieces,
        });
    }
    Ok(out)
}

/// Writes `text` into a text body. `sources` has one entry per character.
fn retype(body: &mut Element, text: &str, sources: &[Source]) -> Result<(), String> {
    let old = read(body)?;
    let paragraph_at = |at: usize| {
        old.iter()
            .position(|p| at <= p.range.end)
            .or(old.len().checked_sub(1))
    };
    let piece_at = |at: usize| {
        let pieces = &old.get(paragraph_at(at)?)?.pieces;
        pieces
            .iter()
            .find(|p| p.range.contains(&at))
            .or(pieces.last())
    };
    let is_break = |s: Source| {
        s.is_old && piece_at(s.at).is_some_and(|p| p.element.is("br") && p.range.contains(&s.at))
    };
    let properties_of = |source: Option<Source>| -> Option<Element> {
        let at = source.map_or(0, |s| s.at);
        match piece_at(at) {
            Some(piece) => piece.element.child("rPr").cloned(),
            None => old.get(paragraph_at(at)?)?.end.clone(),
        }
    };
    let named = |source: Option<Source>, name: &str| {
        let mut e = properties_of(source).unwrap_or_else(|| Element::new(name));
        name.clone_into(&mut e.name);
        e
    };

    // One list of characters per new paragraph, with the paragraph it continues.
    let mut lines = vec![(Some(0), Vec::<(char, Source)>::new())];
    for (c, source) in text.chars().zip(sources.iter().copied()) {
        if c == '\n' && !is_break(source) {
            let next = paragraph_at(source.at).map(|p| p + usize::from(source.is_old));
            lines.push((next, Vec::new()));
        } else if let Some((_, line)) = lines.last_mut() {
            line.push((c, source));
        }
    }

    body.remove("p");
    let mut before: Option<Source> = None;
    for (own, line) in lines {
        let from = line
            .first()
            .and_then(|(_, s)| paragraph_at(s.at))
            .or(own)
            .and_then(|i| old.get(i).or(old.last()));
        let mut p = Element::new("a:p");
        if let Some(properties) = from.and_then(|f| f.properties.clone()) {
            p.push(properties);
        }
        let mut rest = line.as_slice();
        while let Some(((c, source), tail)) = rest.split_first() {
            before = Some(*source);
            if *c == '\n' {
                let mut br = Element::new("a:br");
                if let Some(own) = properties_of(Some(*source)) {
                    br.push(own);
                }
                p.push(br);
                rest = tail;
                continue;
            }
            let piece = piece_at(source.at);
            let same =
                |s: Source| piece_at(s.at).map(|p| p.range.start) == piece.map(|p| p.range.start);
            let count = rest
                .iter()
                .take_while(|(c, s)| *c != '\n' && same(*s))
                .count();
            let (part, tail) = rest.split_at(count.max(1));
            rest = tail;
            let words: String = part.iter().map(|(c, _)| c).collect();
            // A field such as the slide number stays one only while nobody changes its text.
            let whole = part.iter().all(|(_, s)| s.is_old)
                && piece.is_some_and(|p| {
                    p.element.is("fld") && piece_text(&p.element).as_ref() == Some(&words)
                });
            if let (true, Some(piece)) = (whole, piece) {
                p.push(piece.element.clone());
                continue;
            }
            let mut run = Element::new("a:r");
            run.push(named(Some(*source), "a:rPr"));
            run.push(Element::new("a:t")).set_text(&words);
            p.push(run);
        }
        if line.is_empty() {
            let end = match from
                .filter(|f| f.range.is_empty())
                .and_then(|f| f.end.clone())
            {
                Some(end) => end,
                // A paragraph that lost its words keeps their look.
                None => {
                    let near = before.filter(|s| paragraph_at(s.at) == own);
                    let first = from.map(|f| Source {
                        at: f.range.start,
                        is_old: false,
                    });
                    named(near.or(first), "a:endParaRPr")
                }
            };
            p.push(end);
        } else if let Some(end) = from.and_then(|f| f.end.clone()) {
            p.push(end);
        }
        body.push(p);
    }
    Ok(())
}

fn format_range(
    body: &mut Element,
    range: &Range<usize>,
    run: &RunFormat,
    paragraph: &ParagraphFormat,
) {
    let mut at = 0;
    for p in body.elements_mut().filter(|e| e.is("p")) {
        let length: usize = p.elements().filter_map(piece_text).map(|t| t.len()).sum();
        let (from, to) = (at, at + length);
        at = to + 1;
        if range.start > to || range.end < from {
            continue;
        }
        if range.start <= from && range.end >= to {
            format_paragraph(p, run);
        } else {
            visit_range(
                p,
                range.start.max(from) - from,
                range.end.min(to) - from,
                &mut |r| run.write(r.ensure("a:rPr", &[])),
            );
        }
        paragraph.write(p);
    }
}

impl Deck {
    /// Replaces the words of a shape or table cell. `sources` says for each character of `text`
    /// which old character it is or follows, so formatting stays where it was.
    pub fn retype(
        &mut self,
        slide: &str,
        of: &WordsOf,
        text: &str,
        sources: &[Source],
    ) -> Result<(), String> {
        if sources.len() != text.chars().count() {
            return Err("The text and its formatting do not match.".into());
        }
        self.change_words(slide, of, |_, _, body| retype(body, text, sources))
    }

    /// Formats part of a shape's or table cell's words, with the fields of `format_text`.
    pub fn format_words(
        &mut self,
        slide: &str,
        of: &WordsOf,
        range: Range<usize>,
        format: &Value,
    ) -> Result<(), String> {
        let args = Args::of(format, "The formatting")?;
        let run = RunFormat::read(&args)?;
        let paragraph = ParagraphFormat::read(&args)?;
        args.finish()?;
        self.change_words(slide, of, |editor, part, body| {
            let mut run = run.clone();
            editor.resolve_link(part, &mut run)?;
            format_range(body, &range, &run, &paragraph);
            Ok(())
        })
    }

    fn change_words(
        &mut self,
        slide: &str,
        of: &WordsOf,
        work: impl Fn(&mut Editor<'_>, &str, &mut Element) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_unsigned()?;
        let files = Files::new();
        let mut editor = Editor::new(self.clone(), &files);
        let (_, slide) = editor.slide_at(&Value::from(slide))?;
        let mut shape = editor.peek(&slide.part, &of.shape)?;
        work(&mut editor, &slide.part, place(&mut shape, of)?)?;
        let body = place(&mut shape, of)?.clone();
        editor.change(&slide.part, &of.shape, |shape| {
            *place(shape, of)? = body.clone();
            Ok(())
        })?;
        editor.refit.insert((slide.part, of.shape.clone()));
        editor.fit_text();
        *self = editor.deck;
        Ok(())
    }
}
