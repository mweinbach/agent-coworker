//! Splits an .rtf file into control words, groups, and text.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Token<'a> {
    Open,
    Close,
    /// A control word and its number.
    Word(&'a str, Option<i32>),
    /// Marks a group that readers may skip when they don't know its first word.
    Optional,
    /// A byte of text in the code page of its font.
    Byte(u8),
    /// A character that has a symbol of its own.
    Char(char),
    Binary(&'a [u8]),
}

pub struct Tokens<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Tokens<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn take_while(&mut self, is_part: impl Fn(&u8) -> bool) -> &'a str {
        let start = self.at;
        while self.bytes.get(self.at).is_some_and(&is_part) {
            self.at += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.at]).unwrap_or_default()
    }

    fn word(&mut self) -> Token<'a> {
        let word = self.take_while(u8::is_ascii_alphabetic);
        let minus = self.peek() == Some(b'-');
        self.at += usize::from(minus);
        let digits = self.take_while(u8::is_ascii_digit);
        let value = (!digits.is_empty()).then(|| {
            let number = digits.parse::<i64>().unwrap_or(i64::MAX);
            let number = if minus { -number } else { number };
            number.clamp(i32::MIN.into(), i32::MAX.into()) as i32
        });
        if self.peek() == Some(b' ') {
            self.at += 1;
        }
        if word == "bin" {
            let length = value.unwrap_or(0).max(0) as usize;
            let end = self.at.saturating_add(length).min(self.bytes.len());
            let data = &self.bytes[self.at..end];
            self.at = end;
            return Token::Binary(data);
        }
        Token::Word(word, value)
    }

    /// What follows a backslash. `None` for a symbol that means nothing here.
    fn control(&mut self) -> Option<Token<'a>> {
        let next = self.peek()?;
        if next.is_ascii_alphabetic() {
            return Some(self.word());
        }
        self.at += 1;
        Some(match next {
            b'\'' => {
                let digits = self.bytes.get(self.at..self.at + 2)?;
                self.at += 2;
                let digits = std::str::from_utf8(digits).ok()?;
                Token::Byte(u8::from_str_radix(digits, 16).ok()?)
            }
            b'*' => Token::Optional,
            b'~' => Token::Char('\u{a0}'),
            b'_' => Token::Char('\u{2011}'),
            b'-' => Token::Char('\u{ad}'),
            b'\\' | b'{' | b'}' => Token::Byte(next),
            b'\r' | b'\n' => Token::Word("par", None),
            b'\t' => Token::Word("tab", None),
            _ => return None,
        })
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let byte = self.peek()?;
            self.at += 1;
            match byte {
                b'{' => return Some(Token::Open),
                b'}' => return Some(Token::Close),
                b'\\' => {
                    if let Some(token) = self.control() {
                        return Some(token);
                    }
                }
                // Line ends only make the file easier to look at.
                0..=8 | 10..=31 => {}
                _ => return Some(Token::Byte(byte)),
            }
        }
    }
}
