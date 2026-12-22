//! A project for a workbook that has no macros yet.

use uuid::Uuid;

use super::attributes;
use super::{Coder, Parts};
use crate::vba::Storage;
use crate::vba::dir::Directory;
use crate::vba::listing::{Listed, Listing};
use crate::vba::lock::protection;

/// Something that has a module of its own from the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Workbook,
    Worksheet,
    Chart,
}

impl Owner {
    /// The kind of object that the module extends.
    fn base(self) -> &'static str {
        match self {
            Self::Workbook => "00020819",
            Self::Worksheet => "00020820",
            Self::Chart => "00020821",
        }
    }
}

/// An empty project for the workbook and its sheets, by their code names.
pub fn new_project(owners: &[(&str, Owner)]) -> Result<Vec<u8>, String> {
    let id = format!("{{{}}}", Uuid::new_v4().to_string().to_uppercase());
    let list = format!(
        "ID=\"{id}\"\r\nName=\"VBAProject\"\r\nHelpContextID=\"0\"\r\nVersionCompatible32=\"393222000\"\r\n{}\r\n[Host Extender Info]\r\n&H00000001={{3832D640-CF90-11CF-8E43-00A0C911005A}};VBE;&H00000000\r\n\r\n[Workspace]\r\n",
        protection(&id, 0, None, true)
    );
    let dir = Directory::of_new_project();
    let list = Listing::read(list.as_bytes(), dir.encoding);
    let storage = Storage::of_new_project();
    let mut coder = Coder::new(Parts { storage, dir, list })?;
    for (name, owner) in owners {
        let name = coder.free_name(name, None)?;
        let stream = coder.free_stream(&name, "");
        coder.parts.dir.add(&name, &stream, true)?;
        let short = coder.parts.dir.encode(&name).unwrap_or_default();
        coder.parts.list.add(&short, Listed::Document);
        let header = format!(
            "Attribute VB_Base = \"0{{{}-0000-0000-C000-000000000046}}\"\nAttribute VB_PredeclaredId = True\nAttribute VB_Exposed = True\nAttribute VB_Customizable = True",
            owner.base()
        );
        let source = attributes::new(&name, true, &header);
        coder.store(&format!("VBA/{stream}"), &source)?;
    }
    coder.write()
}
