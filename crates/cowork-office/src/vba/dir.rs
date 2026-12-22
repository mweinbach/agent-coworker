//! The `dir` stream: the settings, references, and modules of a project ([MS-OVBA] 2.3.4.2).

use encoding_rs::Encoding;

use super::DAMAGED;

const MAX_MODULES: usize = 2_000;

const CODE_PAGE: u16 = 0x0003;
pub const PROJECT_NAME: u16 = 0x0004;
const VERSION: u16 = 0x0009;
pub const CONSTANTS: u16 = 0x000C;
const MODULE_COUNT: u16 = 0x000F;
const END: u16 = 0x0010;
const COOKIE: u16 = 0x0013;
pub const REFERENCE_NAME: u16 = 0x0016;
const NAME: u16 = 0x0019;
const STREAM: u16 = 0x001A;
const DESCRIPTION: u16 = 0x001C;
const HELP_CONTEXT: u16 = 0x001E;
const IS_PLAIN: u16 = 0x0021;
const IS_CLASS: u16 = 0x0022;
const MODULE_END: u16 = 0x002B;
const MODULE_COOKIE: u16 = 0x002C;
const OFFSET: u16 = 0x0031;
const STREAM_WIDE: u16 = 0x0032;
const NAME_WIDE: u16 = 0x0047;
const DESCRIPTION_WIDE: u16 = 0x0048;

/// One entry of the stream. What a program does not know, it can keep.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    id: u16,
    data: Vec<u8>,
}

/// What the stream says about a module.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    pub name: String,
    pub stream: String,
    /// Where the packed text starts in the module's stream. Before it is compiled code.
    pub offset: usize,
    /// Whether it is a class, a form, or belongs to a document, and not a plain module.
    pub is_class: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directory {
    records: Vec<Record>,
    pub encoding: &'static Encoding,
}

impl Directory {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let mut records = Vec::new();
        let mut encoding = encoding_rs::WINDOWS_1252;
        let mut modules = 0;
        let mut rest = bytes;
        while let Some((head, tail)) = rest.split_first_chunk::<6>() {
            let id = u16::from_le_bytes([head[0], head[1]]);
            let size = u32::from_le_bytes([head[2], head[3], head[4], head[5]]);
            // The version says it has four bytes and has six.
            let size = if id == VERSION { 6 } else { size as usize };
            let data = tail.get(..size).ok_or(DAMAGED)?;
            rest = &tail[size..];
            if id == CODE_PAGE && size >= 2 {
                encoding = encoding_of(u16::from_le_bytes([data[0], data[1]]));
            }
            modules += usize::from(id == NAME);
            if modules > MAX_MODULES {
                return Err("The file has too many macro modules.".into());
            }
            records.push(Record {
                id,
                data: data.to_vec(),
            });
            if id == END {
                break;
            }
        }
        Ok(Self { records, encoding })
    }

    /// The first text of a kind, such as [`PROJECT_NAME`].
    pub fn text(&self, id: u16) -> String {
        self.texts(id).next().unwrap_or_default()
    }

    pub fn texts(&self, id: u16) -> impl Iterator<Item = String> {
        let own = self.records.iter().filter(move |r| r.id == id);
        own.map(|r| decode(self.encoding, &r.data))
    }

    pub fn modules(&self) -> Vec<Entry> {
        let mut all: Vec<Entry> = Vec::new();
        for Record { id, data } in &self.records {
            if *id == NAME {
                let name = decode(self.encoding, data);
                all.push(Entry {
                    stream: name.clone(),
                    name,
                    ..Entry::default()
                });
            }
            let Some(module) = all.last_mut() else {
                continue;
            };
            let utf16 = || encoding_rs::UTF_16LE.decode_without_bom_handling(data).0;
            match *id {
                NAME_WIDE => module.name = utf16().into_owned(),
                STREAM => module.stream = decode(self.encoding, data),
                STREAM_WIDE => module.stream = utf16().into_owned(),
                OFFSET => {
                    if let Some(offset) = data.first_chunk() {
                        module.offset = u32::from_le_bytes(*offset) as usize;
                    }
                }
                IS_CLASS => module.is_class = true,
                _ => {}
            }
        }
        all
    }

    /// The text as the project stores it, or the first character that it cannot store.
    pub fn encode(&self, text: &str) -> Result<Vec<u8>, char> {
        let (bytes, _, is_lossy) = self.encoding.encode(text);
        if !is_lossy {
            return Ok(bytes.into_owned());
        }
        let lost = |c: &char| self.encoding.encode(c.encode_utf8(&mut [0; 4])).2;
        Err(text.chars().find(lost).unwrap_or('?'))
    }

    fn position(&self, module: usize) -> Option<usize> {
        let mut names = (0..self.records.len()).filter(|at| self.records[*at].id == NAME);
        names.nth(module)
    }

    /// The records of a module, from its name to its end.
    fn range(&self, module: usize) -> Option<std::ops::Range<usize>> {
        let start = self.position(module)?;
        let mut rest = self.records[start..].iter();
        let end = rest.position(|r| r.id == MODULE_END)? + start + 1;
        // A module without an end would take the next one with it.
        let next = self.position(module + 1).unwrap_or(end);
        Some(start..end.min(next))
    }

    /// Gives a module another name, and says in which stream its text is now.
    pub fn rename(&mut self, module: usize, name: &str, stream: &str) -> Result<(), String> {
        let short = self.encode(name).map_err(cannot_store)?;
        let short_stream = self.encode(stream).map_err(cannot_store)?;
        let range = self.range(module).ok_or(DAMAGED)?;
        for record in &mut self.records[range] {
            match record.id {
                NAME => record.data = short.clone(),
                STREAM => record.data = short_stream.clone(),
                NAME_WIDE => record.data = wide(name),
                STREAM_WIDE => record.data = wide(stream),
                _ => {}
            }
        }
        Ok(())
    }

    /// Says that the streams of the modules have no compiled code before their text.
    pub fn forget_offsets(&mut self) {
        for record in self.records.iter_mut().filter(|r| r.id == OFFSET) {
            record.data = vec![0; 4];
        }
    }

    pub fn remove(&mut self, module: usize) -> Result<(), String> {
        let range = self.range(module).ok_or(DAMAGED)?;
        self.records.drain(range);
        Ok(())
    }

    /// Adds a module after the others. `stream` is where its text will be.
    pub fn add(&mut self, name: &str, stream: &str, is_class: bool) -> Result<(), String> {
        let new = [
            (NAME, self.encode(name).map_err(cannot_store)?),
            (NAME_WIDE, wide(name)),
            (STREAM, self.encode(stream).map_err(cannot_store)?),
            (STREAM_WIDE, wide(stream)),
            (DESCRIPTION, Vec::new()),
            (DESCRIPTION_WIDE, Vec::new()),
            (OFFSET, vec![0; 4]),
            (HELP_CONTEXT, vec![0; 4]),
            (MODULE_COOKIE, vec![0xff; 2]),
            (if is_class { IS_CLASS } else { IS_PLAIN }, Vec::new()),
            (MODULE_END, Vec::new()),
        ];
        let end = self.records.iter().position(|r| r.id == END);
        let at = end.unwrap_or(self.records.len());
        let new = new.into_iter().map(|(id, data)| Record { id, data });
        self.records.splice(at..at, new);
        Ok(())
    }

    pub fn write(&self) -> Vec<u8> {
        let count = self.records.iter().filter(|r| r.id == NAME).count() as u16;
        let mut out = Vec::new();
        for Record { id, data } in &self.records {
            let data = match *id {
                MODULE_COUNT => &count.to_le_bytes()[..],
                COOKIE | MODULE_COOKIE => &[0xff; 2],
                _ => data,
            };
            let size = if *id == VERSION { 4 } else { data.len() as u32 };
            out.extend(id.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend(data);
        }
        out
    }

    /// The names once more, in the old and the new way to write text.
    pub fn write_names(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        for module in self.modules() {
            out.extend(self.encode(&module.name).map_err(cannot_store)?);
            out.push(0);
            out.extend(wide(&module.name));
            out.extend([0; 2]);
        }
        out.extend([0; 2]);
        Ok(out)
    }

    /// The start of a new project, with the references that Office gives every one.
    pub fn of_new_project() -> Self {
        let wide_and_short = |short: u16, long: u16, text: &str| {
            [(short, text.as_bytes().to_vec()), (long, wide(text))]
        };
        let mut all = vec![
            (0x0001, vec![1, 0, 0, 0]),
            (0x0002, vec![9, 4, 0, 0]),
            (0x0014, vec![9, 4, 0, 0]),
            (CODE_PAGE, 1252_u16.to_le_bytes().to_vec()),
            (PROJECT_NAME, b"VBAProject".to_vec()),
        ];
        all.extend(wide_and_short(0x0005, 0x0040, ""));
        all.extend([
            (0x0006, Vec::new()),
            (0x003D, Vec::new()),
            (0x0007, vec![0; 4]),
            (0x0008, vec![0; 4]),
            (VERSION, vec![1, 0, 0, 0, 1, 0]),
        ]);
        all.extend(wide_and_short(0x000C, 0x003C, ""));
        for (name, library) in REFERENCES {
            all.extend(wide_and_short(REFERENCE_NAME, 0x003E, name));
            let mut data = (library.len() as u32).to_le_bytes().to_vec();
            data.extend(library.as_bytes());
            data.extend([0; 6]);
            all.push((0x000D, data));
        }
        all.extend([
            (MODULE_COUNT, vec![0; 2]),
            (COOKIE, vec![0xff; 2]),
            (END, Vec::new()),
        ]);
        let records = all.into_iter().map(|(id, data)| Record { id, data });
        Self {
            records: records.collect(),
            encoding: encoding_rs::WINDOWS_1252,
        }
    }
}

const REFERENCES: [(&str, &str); 2] = [
    (
        "stdole",
        r"*\G{00020430-0000-0000-C000-000000000046}#2.0#0#C:\Windows\System32\stdole2.tlb#OLE Automation",
    ),
    (
        "Office",
        r"*\G{2DF8D04C-5BFA-101B-BDE5-00AA0044DE52}#2.0#0#C:\Program Files\Common Files\Microsoft Shared\OFFICE16\MSO.DLL#Microsoft Office 16.0 Object Library",
    ),
];

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn cannot_store(lost: char) -> String {
    format!("The macros in this file cannot store the character “{lost}” in a name.")
}

pub fn decode(encoding: &'static Encoding, bytes: &[u8]) -> String {
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

fn encoding_of(code_page: u16) -> &'static Encoding {
    let label = match code_page {
        874 => "windows-874",
        932 => "shift_jis",
        936 | 54936 => "gb18030",
        949 => "euc-kr",
        950 => "big5",
        10000 => "macintosh",
        65001 => "utf-8",
        1250..=1258 => return windows(code_page),
        _ => "windows-1252",
    };
    Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252)
}

fn windows(code_page: u16) -> &'static Encoding {
    Encoding::for_label(format!("windows-{code_page}").as_bytes())
        .unwrap_or(encoding_rs::WINDOWS_1252)
}
