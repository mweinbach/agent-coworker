//! The streams of a PowerPoint 97-2003 file, and where each of its objects is.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Cursor, Read};

use super::record::{Record, record_at, u32_at};
use crate::vba;

const MAX_STREAM_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PROJECT_BYTES: u64 = 64 * 1024 * 1024;
/// Saves that added to the file instead of writing it anew.
const MAX_EDITS: usize = 2_000;
/// Places read from all of the saves together.
const MAX_PLACES: usize = 4_000_000;

const USER_EDIT: u16 = 4085;
const PERSIST_DIRECTORY: u16 = 6002;
pub const DOCUMENT: u16 = 1000;
const CRYPT_SESSION: u16 = 0x2f14;
/// What the `Current User` stream holds when the rest is encrypted.
const ENCRYPTED: u32 = 0xf3d1_c4df;

const DAMAGED: &str = "This PowerPoint 97-2003 file is damaged.";
const PROTECTED: &str =
    "This file is protected with a password. Remove the password in PowerPoint first.";
const TOO_OLD: &str = "This file is from PowerPoint 95 or earlier. Open it in PowerPoint 2003 or earlier, or in LibreOffice, and save it as .pptx.";

pub struct Source {
    document: Vec<u8>,
    pub pictures: Vec<u8>,
    /// The title, author, and other properties.
    pub summary: Vec<u8>,
    /// The number of the object with the macros.
    macros: Option<u32>,
    places: HashMap<u32, usize>,
    root: u32,
}

impl Source {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| DAMAGED)?;
        let is_old = file.exists("/PP40") && !file.exists("/PowerPoint Document");
        let is_dual = file.exists("/PP97_DUALSTORAGE");
        let is_locked = file.exists("/EncryptedPackage") || file.exists("/EncryptedSummary");
        let mut stream = |name: &str| -> Option<Vec<u8>> {
            let mut out = Vec::new();
            let stream = file.open_stream(name).ok()?;
            stream.take(MAX_STREAM_BYTES).read_to_end(&mut out).ok()?;
            Some(out)
        };
        if is_locked {
            return Err(PROTECTED.into());
        }
        if is_old {
            return Err(TOO_OLD.into());
        }
        // A file saved for both PowerPoint 95 and 97 keeps the newer one in a folder.
        let folder = if is_dual { "/PP97_DUALSTORAGE" } else { "" };
        let document = stream(&format!("{folder}/PowerPoint Document"))
            .ok_or("This is not a PowerPoint file.")?;
        let current = stream(&format!("{folder}/Current User")).unwrap_or_default();
        if u32_at(&current, 12) == Some(ENCRYPTED) {
            return Err(PROTECTED.into());
        }
        let mut source = Self {
            pictures: stream(&format!("{folder}/Pictures")).unwrap_or_default(),
            summary: stream("/\u{5}SummaryInformation").unwrap_or_default(),
            macros: None,
            places: HashMap::new(),
            root: 0,
            document,
        };
        let start = u32_at(&current, 16)
            .map(|at| at as usize)
            .filter(|at| source.edit_at(*at).is_some())
            .or_else(|| source.last_edit())
            .ok_or(DAMAGED)?;
        source.read_edits(start)?;
        let document = source.document().ok_or(DAMAGED)?;
        source.macros = document
            .child(LIST)
            .and_then(|list| list.child(MACROS)?.child(MACROS_ATOM))
            .filter(|atom| atom.u32(4).is_some_and(|has| has != 0))
            .and_then(|atom| atom.u32(0));
        Ok(source)
    }

    fn edit_at(&self, at: usize) -> Option<Record<'_>> {
        record_at(&self.document, at)
            .map(|(record, _)| record)
            .filter(|r| r.kind == USER_EDIT)
    }

    /// The newest save, found by reading through the file when its start is not known.
    fn last_edit(&self) -> Option<usize> {
        let (mut at, mut found) = (0, None);
        while let Some((record, end)) = record_at(&self.document, at) {
            if record.kind == USER_EDIT {
                found = Some(at);
            }
            at = end;
        }
        found
    }

    /// Each save lists where changed objects went. The newest place counts.
    fn read_edits(&mut self, start: usize) -> Result<(), String> {
        let mut places = HashMap::new();
        let (mut root, mut locked, mut budget) = (None, false, MAX_PLACES);
        let mut at = start;
        for _ in 0..MAX_EDITS {
            let Some(edit) = self.edit_at(at) else { break };
            root = root.or(edit.u32(16));
            locked |= edit.u32(28).is_some_and(|session| session != 0);
            let directory = edit.u32(12).unwrap_or(0) as usize;
            if let Some((list, _)) = record_at(&self.document, directory)
                && list.kind == PERSIST_DIRECTORY
            {
                read_directory(list, &mut places, &mut budget);
            }
            let previous = edit.u32(8).unwrap_or(0) as usize;
            if previous == 0 || previous >= at {
                break;
            }
            at = previous;
        }
        self.places = places;
        self.root = root.ok_or(DAMAGED)?;
        let is_session = |id: &u32| self.object(*id).is_some_and(|r| r.kind == CRYPT_SESSION);
        if locked || self.places.keys().any(is_session) {
            return Err(PROTECTED.into());
        }
        Ok(())
    }

    pub fn object(&self, id: u32) -> Option<Record<'_>> {
        record_at(&self.document, *self.places.get(&id)?).map(|(record, _)| record)
    }

    /// The macros as the `vbaProject.bin` of a new file. None when there are none.
    pub fn macros(&self) -> Option<Result<Vec<u8>, ()>> {
        let id = self.macros?;
        let read = || {
            let object = self.object(id).filter(|r| r.kind == STORAGE)?;
            // The project is a file of its own, which most programs pack.
            let project = if object.instance == 1 {
                let mut out = Vec::new();
                let packed = object.data.get(4..)?;
                flate2::read::ZlibDecoder::new(packed)
                    .take(MAX_PROJECT_BYTES)
                    .read_to_end(&mut out)
                    .ok()?;
                out.into()
            } else {
                Cow::Borrowed(object.data)
            };
            vba::extract_project(&project).ok()?
        };
        Some(read().ok_or(()))
    }

    pub fn document(&self) -> Option<Record<'_>> {
        self.object(self.root).filter(|r| r.kind == DOCUMENT)
    }
}

const LIST: u16 = 2000;
const MACROS: u16 = 1023;
const MACROS_ATOM: u16 = 1024;
const STORAGE: u16 = 4113;

fn read_directory(list: Record<'_>, places: &mut HashMap<u32, usize>, budget: &mut usize) {
    let mut at = 0;
    while let Some(head) = list.u32(at) {
        at += 4;
        let (first, count) = (head & 0xf_ffff, head >> 20);
        for i in 0..count {
            let Some(place) = list.u32(at).filter(|_| *budget > 0) else {
                return;
            };
            at += 4;
            *budget -= 1;
            places.entry(first + i).or_insert(place as usize);
        }
    }
}
