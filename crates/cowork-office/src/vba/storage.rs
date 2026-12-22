//! The compound file that a VBA project is, and the folders inside older Office files that hold one.

use std::io::{Cursor, Read as _, Write as _};
use std::time::SystemTime;

use cfb::CompoundFile;

use super::{DAMAGED, TOO_LARGE};
use crate::zip_guard::MAX_OOXML_ENTRY_BYTES;

/// A project becomes a part of a newer file, and those are not larger than this.
const MAX_PROJECT_BYTES: usize = MAX_OOXML_ENTRY_BYTES;
const MAX_ENTRIES: usize = 20_000;
/// Forms may hold frames that hold frames.
const MAX_DEPTH: usize = 32;

/// What a compound file says about a storage or stream besides its name and content.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Marks {
    clsid: uuid::Uuid,
    state: u32,
    times: [SystemTime; 2],
}

impl Marks {
    fn none() -> Self {
        Self {
            clsid: uuid::Uuid::nil(),
            state: 0,
            times: [SystemTime::UNIX_EPOCH; 2],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    /// Such as `VBA/dir`.
    path: String,
    marks: Marks,
    /// None for a storage.
    data: Option<Vec<u8>>,
}

/// Everything in a project's compound file, in the order it is stored in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storage {
    root: Marks,
    items: Vec<Item>,
}

type Source<'a> = CompoundFile<Cursor<&'a [u8]>>;

fn marks(entry: &cfb::Entry) -> Marks {
    Marks {
        clsid: *entry.clsid(),
        state: entry.state_bits(),
        times: [entry.created(), entry.modified()],
    }
}

/// The folder with the project: the file itself, or a folder at its top such as
/// `_VBA_PROJECT_CUR` of a workbook or `Macros` of a document. Folders further in belong to
/// files that are embedded in this one.
fn project_folder(file: &Source<'_>) -> Option<String> {
    let has_project = |folder: &str| file.is_stream(format!("{folder}/VBA/dir"));
    if has_project("") {
        return Some(String::new());
    }
    file.read_root_storage()
        .take(MAX_ENTRIES)
        .filter(cfb::Entry::is_storage)
        .map(|entry| format!("/{}", entry.name()))
        .find(|folder| has_project(folder))
}

/// Whether a compound file is or holds a VBA project.
pub fn has_project(bytes: &[u8]) -> bool {
    CompoundFile::open(Cursor::new(bytes)).is_ok_and(|file| project_folder(&file).is_some())
}

impl Storage {
    /// Reads the project of a compound file, which may be a `vbaProject.bin` or an older Office
    /// file. None when there is no project.
    pub fn read(bytes: &[u8]) -> Result<Option<Self>, String> {
        let mut file = CompoundFile::open(Cursor::new(bytes)).map_err(|_| DAMAGED)?;
        let Some(folder) = project_folder(&file) else {
            return Ok(None);
        };
        let top = if folder.is_empty() { "/" } else { &folder };
        let root = marks(&file.entry(top).map_err(|_| DAMAGED)?);
        let depth_of_top = folder.matches('/').count();
        let mut entries = Vec::new();
        for entry in file.walk_storage(top).map_err(|_| DAMAGED)?.skip(1) {
            let depth = entry.path().components().count() - 1 - depth_of_top;
            if entries.len() >= MAX_ENTRIES || depth > MAX_DEPTH {
                return Err(TOO_LARGE.into());
            }
            // These would name another place when the path is followed.
            if matches!(entry.name(), "" | "." | "..") || entry.name().contains(['/', '\\', ':']) {
                return Err(DAMAGED.into());
            }
            entries.push(entry);
        }
        let mut left = MAX_PROJECT_BYTES as u64;
        let mut items = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut names = entry.path().components().skip(1 + depth_of_top);
            let mut path = String::new();
            names.try_for_each(|name| {
                path.push_str(if path.is_empty() { "" } else { "/" });
                path.push_str(name.as_os_str().to_str()?);
                Some(())
            });
            let mut data = None;
            if entry.is_stream() {
                left = left.checked_sub(entry.len()).ok_or(TOO_LARGE)?;
                let mut content = Vec::new();
                let stream = file.open_stream(entry.path()).map_err(|_| DAMAGED)?;
                stream
                    .take(entry.len())
                    .read_to_end(&mut content)
                    .map_err(|_| DAMAGED)?;
                data = Some(content);
            }
            items.push(Item {
                path,
                marks: marks(&entry),
                data,
            });
        }
        Ok(Some(Self { root, items }))
    }

    fn position(&self, path: &str) -> Option<usize> {
        self.items
            .iter()
            .position(|item| item.path.eq_ignore_ascii_case(path))
    }

    /// The content of a stream such as `VBA/dir`.
    pub fn stream(&self, path: &str) -> Option<&[u8]> {
        self.items[self.position(path)?].data.as_deref()
    }

    /// The names of the storages at the top, such as those of the forms.
    pub fn storages(&self) -> impl Iterator<Item = &str> {
        let own = self.items.iter().filter(|item| item.data.is_none());
        own.map(|item| &*item.path).filter(|p| !p.contains('/'))
    }

    /// An empty project.
    pub fn of_new_project() -> Self {
        let mut new = Self {
            root: Marks::none(),
            items: Vec::new(),
        };
        new.items.push(Item {
            path: "VBA".into(),
            marks: Marks::none(),
            data: None,
        });
        new
    }

    /// Changes a stream, or adds one to a storage that is there.
    pub fn set(&mut self, path: &str, data: Vec<u8>) {
        match self.position(path) {
            Some(at) => self.items[at].data = Some(data),
            None => self.items.push(Item {
                path: path.to_owned(),
                marks: Marks::none(),
                data: Some(data),
            }),
        }
    }

    pub fn rename(&mut self, path: &str, new: &str) {
        if let Some(at) = self.position(path) {
            new.clone_into(&mut self.items[at].path);
        }
    }

    /// Takes out a stream, or a storage with everything in it.
    pub fn remove(&mut self, path: &str) {
        self.remove_where(|own| {
            let start = own.get(..path.len());
            start.is_some_and(|s| s.eq_ignore_ascii_case(path))
                && matches!(own.as_bytes().get(path.len()), None | Some(b'/'))
        });
    }

    pub fn remove_where(&mut self, is_gone: impl Fn(&str) -> bool) {
        self.items.retain(|item| !is_gone(&item.path));
    }

    /// The project as a file of its own, as newer Office files hold it.
    pub fn write(&self) -> Result<Vec<u8>, String> {
        let fail = |_: std::io::Error| DAMAGED.to_owned();
        // Office itself writes the older version of the format, with small sectors.
        let mut file = CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
            .map_err(fail)?;
        let root = Item {
            path: String::new(),
            marks: self.root.clone(),
            data: None,
        };
        for item in std::iter::once(&root).chain(&self.items) {
            let path = format!("/{}", item.path);
            match &item.data {
                Some(data) => {
                    let mut stream = file.create_new_stream(&path).map_err(fail)?;
                    stream.write_all(data).map_err(fail)?;
                }
                None => {
                    if !item.path.is_empty() {
                        file.create_storage(&path).map_err(fail)?;
                    }
                    file.set_storage_clsid(&path, item.marks.clsid)
                        .map_err(fail)?;
                    let [created, modified] = item.marks.times;
                    file.set_created_time(&path, created).map_err(fail)?;
                    file.set_modified_time(&path, modified).map_err(fail)?;
                }
            }
            if item.marks.state != 0 {
                file.set_state_bits(&path, item.marks.state).map_err(fail)?;
            }
        }
        file.flush().map_err(fail)?;
        let bytes = file.into_inner().into_inner();
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err(TOO_LARGE.into());
        }
        Ok(bytes)
    }
}
