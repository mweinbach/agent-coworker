//! The `PROJECT` stream: the modules once more with their kinds, the protection, and the windows
//! of the VBA editor, as lines of text ([MS-OVBA] 2.3.1).

use encoding_rs::Encoding;

use super::dir::decode;

/// The words that lines about modules start with.
const DOCUMENT: &str = "Document";
const MODULE: &str = "Module";
const CLASS: &str = "Class";
const FORM: &str = "BaseClass";
const PACKAGE: &str = "Package";
const WINDOWS: &str = "[Workspace]";

/// What the lines say about a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    Document,
    Module,
    Class,
    Form,
}

/// The lines as they are stored. Those that are not understood stay as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    lines: Vec<Vec<u8>>,
    encoding: &'static Encoding,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The parts of `Module=Module1` or `Document=Sheet1/&H00000000`.
fn parts(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let value = value.split('/').next().unwrap_or_default();
    Some((key.trim(), value.trim()))
}

impl Listing {
    pub fn read(bytes: &[u8], encoding: &'static Encoding) -> Self {
        let lines = bytes.split(|b| *b == b'\n');
        let lines = lines.map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec());
        Self {
            lines: lines.collect(),
            encoding,
        }
    }

    pub fn write(&self) -> Vec<u8> {
        self.lines.join(&b"\r\n"[..])
    }

    fn line(&self, at: usize) -> String {
        decode(self.encoding, &self.lines[at])
    }

    /// Where the first group in brackets starts, which is after all settings.
    fn end_of_settings(&self) -> usize {
        let group = self.lines.iter().position(|line| line.starts_with(b"["));
        group.unwrap_or(self.lines.len())
    }

    /// The line that lists a module, and what it says.
    fn find(&self, module: &str) -> Option<(usize, Listed)> {
        (0..self.end_of_settings()).find_map(|at| {
            let line = self.line(at);
            let (key, name) = parts(&line)?;
            let kinds = [
                (DOCUMENT, Listed::Document),
                (MODULE, Listed::Module),
                (CLASS, Listed::Class),
                (FORM, Listed::Form),
            ];
            let kind = kinds.iter().find(|k| k.0.eq_ignore_ascii_case(key))?.1;
            same(name, module).then_some((at, kind))
        })
    }

    pub fn kind(&self, module: &str) -> Option<Listed> {
        self.find(module).map(|found| found.1)
    }

    /// A setting, without the quotes around it.
    pub fn setting(&self, key: &str) -> Option<String> {
        (0..self.end_of_settings()).find_map(|at| {
            let line = self.line(at);
            let (own, value) = line.split_once('=')?;
            let is_own = own.trim().eq_ignore_ascii_case(key);
            is_own.then(|| value.trim().trim_matches('"').to_owned())
        })
    }

    /// The line that places the module's window.
    fn window(&self, module: &str) -> Option<usize> {
        let start = self.windows()?;
        let own = |at: &usize| parts(&self.line(*at)).is_some_and(|(name, _)| same(name, module));
        (start..self.lines.len()).find(own)
    }

    fn windows(&self) -> Option<usize> {
        let is_title = |line: &Vec<u8>| line.eq_ignore_ascii_case(WINDOWS.as_bytes());
        Some(self.lines.iter().position(is_title)? + 1)
    }

    /// Adds a module that has these bytes as its name.
    pub fn add(&mut self, name: &[u8], kind: Listed) {
        let key = match kind {
            Listed::Document => DOCUMENT,
            Listed::Module => MODULE,
            Listed::Class => CLASS,
            Listed::Form => FORM,
        };
        let is_item = |at: &usize| {
            let line = self.line(*at);
            let key = line.split('=').next().unwrap_or_default().trim();
            [DOCUMENT, MODULE, CLASS, FORM, PACKAGE, "ID"]
                .iter()
                .any(|own| own.eq_ignore_ascii_case(key))
        };
        let last = (0..self.end_of_settings()).rev().find(is_item);
        let mut line = format!("{key}=").into_bytes();
        line.extend(name);
        if kind == Listed::Document {
            line.extend(b"/&H00000000");
        }
        self.lines.insert(last.map_or(0, |at| at + 1), line);
        if let Some(start) = self.windows() {
            let is_window = |at: &usize| self.lines[*at].contains(&b'=');
            let end = (start..self.lines.len()).rev().find(is_window);
            // Closed, and with no place yet.
            let window = [name, b"=0, 0, 0, 0, C"].concat();
            self.lines.insert(end.map_or(start, |at| at + 1), window);
        }
    }

    pub fn rename(&mut self, module: &str, name: &[u8]) {
        for (at, is_window) in [
            (self.find(module).map(|found| found.0), false),
            (self.window(module), true),
        ] {
            let Some(line) = at.map(|at| &mut self.lines[at]) else {
                continue;
            };
            let equals = line.iter().position(|b| *b == b'=').unwrap_or(line.len());
            if is_window {
                line.splice(..equals, name.iter().copied());
            } else {
                line.truncate(equals + 1);
                line.extend(name);
            }
        }
    }

    pub fn remove(&mut self, module: &str) {
        if let Some(window) = self.window(module) {
            self.lines.remove(window);
        }
        if let Some((at, _)) = self.find(module) {
            self.lines.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "ID=\"{1}\"\r\nDocument=ThisWorkbook/&H00000000\r\nPackage={2}\r\nBaseClass=Form1\r\nName=\"Class1\"\r\nOdd line\r\n\r\n[Host Extender Info]\r\nModule=NotThis\r\n\r\n[Workspace]\r\nThisWorkbook=1, 2, 3, 4, \r\nForm1=0, 0, 0, 0, C, 5, 6, 7, 8, \r\n";

    #[test]
    fn lines_about_modules_change_and_the_others_stay() {
        let mut list = Listing::read(TEXT.as_bytes(), encoding_rs::WINDOWS_1252);
        assert_eq!(list.write(), TEXT.as_bytes());
        assert_eq!(list.kind("thisworkbook"), Some(Listed::Document));
        assert_eq!(list.kind("FORM1"), Some(Listed::Form));
        assert_eq!((list.kind("Class1"), list.kind("NotThis")), (None, None));
        assert_eq!(list.setting("name").as_deref(), Some("Class1"));

        list.add(b"Tools", Listed::Module);
        let text = String::from_utf8(list.write()).unwrap();
        assert!(
            text.contains("BaseClass=Form1\r\nModule=Tools\r\nName="),
            "{text}"
        );
        assert!(
            text.ends_with("7, 8, \r\nTools=0, 0, 0, 0, C\r\n"),
            "{text}"
        );
        list.rename("TOOLS", b"Kit");
        let text = String::from_utf8(list.write()).unwrap();
        assert!(text.contains("\r\nModule=Kit\r\n") && text.ends_with("\r\nKit=0, 0, 0, 0, C\r\n"));
        list.remove("kit");
        assert_eq!(list.write(), TEXT.as_bytes());

        let mut empty = Listing::read(b"", encoding_rs::WINDOWS_1252);
        empty.add(b"A", Listed::Class);
        assert_eq!(empty.kind("a"), Some(Listed::Class));
        empty.remove("A");
        assert_eq!(empty.write(), b"");
    }
}
