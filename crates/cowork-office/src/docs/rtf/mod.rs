//! Reads Rich Text Format for [`super::wml`] to write as .docx.
//!
//! A file is a run of control words, groups, and text. [`tokens`] splits it up, and [`reader`] goes
//! through it with the formatting that is in force. What isn't understood is left out.

mod header;
mod looks;
mod pages;
mod plain;
mod reader;
mod rows;
mod shapes;
#[cfg(test)]
mod tests;
mod tokens;

pub use self::plain::plain_text;
pub use self::reader::read;

pub fn is_rtf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"{\\rtf")
}
