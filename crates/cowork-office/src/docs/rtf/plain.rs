//! The text alone, for documents that are too long to show with their formatting.

use std::collections::HashMap;

use super::super::codepage;
use super::header::page_of;
use super::tokens::{Token, Tokens};

/// Groups with something that isn't text of the document.
const HIDDEN: &[&str] = &[
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "themedata",
    "fldinst",
    "filetbl",
    "revtbl",
    "nonshppict",
];
const MAX_GROUPS: usize = 10_000;

#[derive(Clone, Copy)]
struct State {
    skip: bool,
    in_fonts: bool,
    font: i32,
    /// Characters after a Unicode one that stand in for it.
    spare: i32,
}

/// Puts together the characters that take two numbers.
#[derive(Debug, Default)]
pub struct Units(Option<u16>);

impl Units {
    /// The numbers are stored as signed 16-bit ones.
    pub fn push(&mut self, number: i32) -> Option<char> {
        let unit = number as u16;
        match (self.0.take(), unit) {
            (_, 0xd800..=0xdbff) => {
                self.0 = Some(unit);
                None
            }
            (Some(first), 0xdc00..=0xdfff) => char::decode_utf16([first, unit])
                .next()
                .and_then(Result::ok),
            _ => char::from_u32(unit.into()),
        }
    }
}

/// At most about `limit` bytes of text.
pub fn plain_text(bytes: &[u8], limit: usize) -> String {
    let mut out = String::new();
    let mut state = State {
        skip: false,
        in_fonts: false,
        font: 0,
        spare: 1,
    };
    let mut stack = Vec::new();
    let mut page = codepage::WESTERN;
    let mut pages: HashMap<i32, u16> = HashMap::new();
    let mut waiting = Vec::new();
    let mut pending = 0;
    let mut units = Units::default();
    for token in Tokens::new(bytes) {
        if let Token::Byte(byte) = token {
            if pending > 0 {
                pending -= 1;
            } else if !state.skip {
                waiting.push(byte);
            }
            continue;
        }
        if !waiting.is_empty() {
            let own = pages.get(&state.font).copied();
            // The names of symbols mean more than the places they have in their font.
            let page = own.filter(|p| *p != codepage::SYMBOLS).unwrap_or(page);
            out.push_str(&codepage::decode(&waiting, page));
            waiting.clear();
        }
        if out.len() > limit {
            break;
        }
        match token {
            Token::Open => {
                if stack.len() < MAX_GROUPS {
                    stack.push(state);
                }
                pending = 0;
            }
            Token::Close => {
                state = stack.pop().unwrap_or(state);
                pending = 0;
            }
            Token::Optional => state.skip = true,
            Token::Char(_) if pending > 0 => pending -= 1,
            Token::Char(c) if !state.skip => out.push(c),
            Token::Word("u", number) => {
                let c = units.push(number.unwrap_or(0));
                out.extend(c.filter(|_| !state.skip));
                pending = state.spare;
            }
            Token::Word("uc", number) => state.spare = number.unwrap_or(1).clamp(0, 16),
            Token::Word("ansicpg", Some(number)) => {
                page = u16::try_from(number).unwrap_or(page);
            }
            Token::Word("fonttbl", _) => (state.skip, state.in_fonts) = (true, true),
            Token::Word("f", number) => state.font = number.unwrap_or(0),
            Token::Word("fcharset", Some(number)) if state.in_fonts => {
                pages.extend(page_of(number).map(|p| (state.font, p)));
            }
            Token::Word(word, _) if HIDDEN.contains(&word) => state.skip = true,
            Token::Word(word, _) if !state.skip => {
                if let Some(text) = said(word) {
                    out.push_str(text);
                } else if matches!(word, "par" | "row" | "sect" | "page" | "nestrow") {
                    out.push('\n');
                } else if matches!(word, "cell" | "nestcell") {
                    out.push_str(" | ");
                }
            }
            _ => {}
        }
    }
    out
}

/// The text that a control word stands for.
pub fn said(word: &str) -> Option<&'static str> {
    Some(match word {
        "line" | "lbr" | "softline" => "\n",
        "tab" => "\t",
        "emdash" => "\u{2014}",
        "endash" => "\u{2013}",
        "lquote" => "\u{2018}",
        "rquote" => "\u{2019}",
        "ldblquote" => "\u{201c}",
        "rdblquote" => "\u{201d}",
        "bullet" => "\u{2022}",
        "enspace" => "\u{2002}",
        "emspace" => "\u{2003}",
        "qmspace" => "\u{2005}",
        "zwj" => "\u{200d}",
        "zwnj" => "\u{200c}",
        "zwbo" => "\u{200b}",
        "zwnbo" => "\u{2060}",
        "ltrmark" => "\u{200e}",
        "rtlmark" => "\u{200f}",
        _ => return None,
    })
}
