//! Splits HTML into tags and text. It never fails: what isn't a tag is text.

use std::borrow::Cow;

/// Attributes kept for one tag. The rest are read past.
const MAX_ATTRIBUTES: usize = 40;

#[derive(Debug, PartialEq)]
pub(super) enum Token<'a> {
    Open(Tag<'a>),
    Close(String),
    Text(Cow<'a, str>),
    /// What a `<style>` element holds.
    Style(&'a str),
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Tag<'a> {
    pub name: String,
    pub attributes: Vec<(String, Cow<'a, str>)>,
}

impl Tag<'_> {
    pub fn attr(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_ref())
    }

    /// A whole number, with whatever follows it left out.
    pub fn number(&self, name: &str) -> Option<i64> {
        let value = self.attr(name)?.trim();
        let digits = value.strip_prefix('-').unwrap_or(value);
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        value[..value.len() - digits.len() + end].parse().ok()
    }
}

pub(super) struct Tokens<'a> {
    rest: &'a str,
}

impl<'a> Tokens<'a> {
    pub fn new(html: &'a str) -> Self {
        Self { rest: html }
    }

    /// Reads up to and past `end`, or everything when it isn't there.
    fn until(&mut self, end: &str) -> &'a str {
        let (before, after) = match self.rest.find(end) {
            Some(at) => (&self.rest[..at], &self.rest[at + end.len()..]),
            None => (self.rest, ""),
        };
        self.rest = after;
        before
    }

    /// What is before the end tag of an element that holds no other tags.
    fn raw(&mut self, name: &str) -> &'a str {
        let bytes = self.rest.as_bytes();
        let mut from = 0;
        let end = loop {
            let Some(at) = self.rest[from..].find("</").map(|at| from + at) else {
                break bytes.len();
            };
            let tail = &bytes[at + 2..];
            if tail
                .get(..name.len())
                .is_some_and(|t| t.eq_ignore_ascii_case(name.as_bytes()))
            {
                break at;
            }
            from = at + 2;
        };
        let inside = &self.rest[..end];
        self.rest = &self.rest[end..];
        self.until(">");
        inside
    }

    /// A tag from its name on.
    fn tag(&mut self) -> Tag<'a> {
        let name_end = |c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>');
        let end = self.rest.find(name_end).unwrap_or(self.rest.len());
        let mut tag = Tag {
            name: self.rest[..end].to_ascii_lowercase(),
            attributes: Vec::new(),
        };
        self.rest = &self.rest[end..];
        loop {
            self.rest = self
                .rest
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
            if self.rest.is_empty() {
                return tag;
            }
            if let Some(rest) = self.rest.strip_prefix('>') {
                self.rest = rest;
                return tag;
            }
            let end = |c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>' | '=');
            // A stray "=" starts a name.
            let first = self.rest.chars().next().map_or(0, char::len_utf8);
            let end = self.rest[first..]
                .find(end)
                .map_or(self.rest.len(), |at| at + first);
            let name = &self.rest[..end];
            self.rest = self.rest[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
            let mut value = "";
            if let Some(rest) = self.rest.strip_prefix('=') {
                self.rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
                value = match self.rest.chars().next() {
                    Some(quote @ ('"' | '\'')) => {
                        self.rest = &self.rest[1..];
                        self.until(if quote == '"' { "\"" } else { "'" })
                    }
                    _ => {
                        let end = |c: char| c.is_ascii_whitespace() || c == '>';
                        let end = self.rest.find(end).unwrap_or(self.rest.len());
                        let value = &self.rest[..end];
                        self.rest = &self.rest[end..];
                        value
                    }
                };
            }
            if tag.attributes.len() < MAX_ATTRIBUTES {
                tag.attributes
                    .push((name.to_ascii_lowercase(), decode(value)));
            }
        }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let bytes = self.rest.as_bytes();
            let is_tag = |at: usize| match bytes.get(at + 1) {
                Some(b'/' | b'!' | b'?') => true,
                Some(c) => c.is_ascii_alphabetic(),
                None => false,
            };
            let mut from = 0;
            let end = loop {
                match self.rest[from..].find('<').map(|at| from + at) {
                    Some(at) if is_tag(at) => break at,
                    Some(at) => from = at + 1,
                    None => break self.rest.len(),
                }
            };
            if end > 0 {
                let text = &self.rest[..end];
                self.rest = &self.rest[end..];
                return Some(Token::Text(decode(text)));
            }
            if let Some(rest) = self.rest.strip_prefix("<!--") {
                self.rest = rest;
                self.until("-->");
                continue;
            }
            if matches!(bytes.get(1), Some(b'!' | b'?')) {
                self.until(">");
                continue;
            }
            if let Some(rest) = self.rest.strip_prefix("</") {
                self.rest = rest;
                let name = self.until(">").trim();
                let end = name.find(|c: char| c.is_ascii_whitespace() || c == '/');
                let name = &name[..end.unwrap_or(name.len())];
                return Some(Token::Close(name.to_ascii_lowercase()));
            }
            self.rest = &self.rest[1..];
            let tag = self.tag();
            match tag.name.as_str() {
                "style" => return Some(Token::Style(self.raw("style"))),
                "script" | "title" | "textarea" | "iframe" | "noscript" | "template" | "xml"
                | "svg" | "math" | "object" => {
                    self.raw(&tag.name);
                }
                _ => return Some(Token::Open(tag)),
            }
        }
    }
}

/// The characters from U+00A0 to U+00FF, which have names in this order.
const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";

const SYMBOLS: &str = "amp& lt< gt> quot\" apos' ndash– mdash— lsquo‘ rsquo’ sbquo‚ ldquo“ rdquo” bdquo„ dagger† Dagger‡ bull• hellip… permil‰ prime′ Prime″ lsaquo‹ rsaquo› euro€ trade™ larr← uarr↑ rarr→ darr↓ harr↔ rArr⇒ hArr⇔ minus− lowast∗ radic√ infin∞ asymp≈ ne≠ equiv≡ le≤ ge≥ sum∑ prod∏ part∂ int∫ OEligŒ oeligœ ScaronŠ scaronš YumlŸ fnofƒ circˆ tilde˜ checkmark✓ squ□ loz◊ hearts♥ alphaα betaβ gammaγ deltaδ epsilonε thetaθ lambdaλ muμ piπ sigmaσ tauτ phiφ omegaω DeltaΔ SigmaΣ OmegaΩ";

fn named(name: &str) -> Option<char> {
    match name {
        "ensp" => return Some('\u{2002}'),
        "emsp" => return Some('\u{2003}'),
        "thinsp" => return Some('\u{2009}'),
        "zwnj" => return Some('\u{200c}'),
        "zwj" => return Some('\u{200d}'),
        "lrm" => return Some('\u{200e}'),
        "rlm" => return Some('\u{200f}'),
        "Tab" => return Some('\t'),
        "NewLine" => return Some('\n'),
        _ => {}
    }
    if let Some(at) = LATIN.split(' ').position(|n| n == name) {
        return char::from_u32(0xa0 + at as u32);
    }
    SYMBOLS.split(' ').find_map(|entry| {
        let mut rest = entry.strip_prefix(name)?.chars();
        rest.next().filter(|_| rest.next().is_none())
    })
}

/// A character reference at the start of the text, and its length.
fn reference(text: &str) -> Option<(char, usize)> {
    let body = &text[1..];
    if let Some(number) = body.strip_prefix('#') {
        let (digits, radix, start) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16, 3),
            None => (number, 10, 2),
        };
        let len = digits.bytes().take_while(|b| (*b as char).is_digit(radix));
        let len = len.count();
        let code = u32::from_str_radix(&digits[..len], radix);
        if len == 0 {
            return None;
        }
        // Old Word and Windows files use these for quotation marks and dashes.
        const WINDOWS: [char; 32] = [
            '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}',
            'Ž', '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›',
            'œ', '\u{fffd}', 'ž', 'Ÿ',
        ];
        let c = match code {
            Ok(code @ 0x80..=0x9f) => WINDOWS[(code - 0x80) as usize],
            Ok(code) => char::from_u32(code)
                .filter(|c| *c != '\0')
                .unwrap_or('\u{fffd}'),
            Err(_) => '\u{fffd}',
        };
        let end = start + len;
        return Some((c, end + usize::from(text[end..].starts_with(';'))));
    }
    let len = body.bytes().take(12).take_while(u8::is_ascii_alphanumeric);
    let len = len.count();
    let c = named(&body[..len])?;
    Some((c, 1 + len + usize::from(body[len..].starts_with(';'))))
}

/// The text that character references stand for.
pub(super) fn decode(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let len = match reference(rest) {
            Some((c, len)) => {
                out.push(c);
                len
            }
            None => {
                out.push('&');
                1
            }
        };
        rest = &rest[len..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_text_and_references_are_told_apart() {
        let html = "a &lt; b &amp;amp; &eacute;&#8217;&#x2014;&#146;&nope; 1 < 2<!-- <b> --><B Class=\"x y\" title='a>b' hidden data=1>c</B ><style>p>b{}</STYLE>d<script>if(a<b){}</script><![if !x]>e<";
        let mut out = String::new();
        for token in Tokens::new(html) {
            match token {
                Token::Open(tag) => {
                    assert_eq!(tag.attr("class"), Some("x y"));
                    assert_eq!(tag.attr("title"), Some("a>b"));
                    assert_eq!(tag.attr("hidden"), Some(""));
                    assert_eq!(tag.number("data"), Some(1));
                    out.push_str(&format!("[{}]", tag.name));
                }
                Token::Close(name) => out.push_str(&format!("[/{name}]")),
                Token::Text(text) => out.push_str(&text),
                Token::Style(css) => out.push_str(&format!("{{{css}}}")),
            }
        }
        assert_eq!(out, "a < b &amp; é’—’&nope; 1 < 2[b]c[/b]{p>b{}}de<");
        assert_eq!(decode("&yuml;&nbsp;&euro;"), "ÿ\u{a0}€");
    }
}
