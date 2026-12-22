//! What a click on text or a shape does.

use std::collections::HashMap;

use super::parts::Parts;
use super::record::Record;
use super::remarks::{Remark, Remarks};
use crate::slides::xml::escape;

const LINK: u16 = 4055;
const LINK_ATOM: u16 = 4051;
const ACTION: u16 = 4083;

/// A click as the file stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Click {
    pub sound: u32,
    link: u32,
    action: u8,
    jump: u8,
    flags: u8,
    kind: u8,
    /// The macro or custom show it starts.
    name: String,
}

impl Click {
    pub fn read(record: Record<'_>) -> Option<Self> {
        let atom = record.child(ACTION)?;
        Some(Self {
            sound: atom.u32(0)?,
            link: atom.u32(4)?,
            action: atom.u8(8)?,
            jump: atom.u8(10)?,
            flags: atom.u8(11)?,
            kind: atom.u8(12)?,
            name: record.string(2).unwrap_or_default(),
        })
    }
}

/// Where the file's links lead.
#[derive(Default)]
pub struct Links {
    targets: HashMap<u32, (String, String)>,
    /// The part of each slide, by the number links use.
    pub slides: HashMap<u32, String>,
    pub shows: Vec<String>,
    /// Whether the macros come along, so that buttons can still run them.
    pub has_macros: bool,
}

impl Links {
    pub fn read(list: Record<'_>) -> Self {
        let mut out = Self::default();
        for link in list.named(LINK) {
            if let Some(number) = link.child(LINK_ATOM).and_then(|a| a.u32(0)) {
                let target = link.string(1).unwrap_or_default();
                let place = link.string(3).unwrap_or_default();
                out.targets.insert(number, (target, place));
            }
        }
        out
    }

    /// The `a:hlinkClick` for a click, or nothing when it does nothing here.
    pub fn to_xml(
        &self,
        click: &Click,
        owner: &str,
        parts: &mut Parts,
        sound: Option<(String, String)>,
        remarks: &Remarks,
    ) -> Option<String> {
        let jump = |name: &str| {
            Some((
                String::new(),
                format!("ppaction://hlinkshowjump?jump={name}"),
            ))
        };
        let found = match (click.action, click.jump) {
            (3, 1) => jump("nextslide"),
            (3, 2) => jump("previousslide"),
            (3, 3) => jump("firstslide"),
            (3, 4) => jump("lastslide"),
            (3, 5) => jump("lastslideviewed"),
            (3, 6) => jump("endshow"),
            (4 | 3, _) => self.follow(click, owner, parts),
            (7, _) => self
                .shows
                .iter()
                .position(|name| *name == click.name)
                .map(|at| (String::new(), format!("ppaction://customshow?id={at}"))),
            (1, _) if self.has_macros && !click.name.is_empty() => {
                let name = escape(&click.name);
                Some((String::new(), format!("ppaction://macro?name={name}")))
            }
            (1, _) => {
                remarks.add(Remark::LostMacro);
                None
            }
            (2, _) => {
                remarks.add(Remark::Programs);
                None
            }
            (6, _) => Some((String::new(), "ppaction://media".into())),
            _ => None,
        };
        if found.is_none() && sound.is_none() {
            return None;
        }
        let (rel, action) = found.unwrap_or_else(|| (String::new(), "ppaction://noaction".into()));
        let mut out = format!(r#"<a:hlinkClick r:id="{rel}""#);
        if !action.is_empty() {
            out.push_str(&format!(r#" action="{action}""#));
        }
        if click.flags & 1 != 0 {
            out.push_str(r#" highlightClick="1""#);
        }
        match sound {
            Some((rel, name)) => out.push_str(&format!(
                r#"><a:snd r:embed="{rel}" name="{}"/></a:hlinkClick>"#,
                escape(&name)
            )),
            None => out.push_str("/>"),
        }
        Some(out)
    }

    fn follow(&self, click: &Click, owner: &str, parts: &mut Parts) -> Option<(String, String)> {
        let (target, place) = self.targets.get(&click.link)?;
        // `256,1,Title` names a slide of this file.
        if click.kind == 7 || (target.is_empty() && !place.is_empty()) {
            let number = place.split(',').next()?.trim().parse().ok()?;
            let part = self.slides.get(&number)?;
            let rel = parts.relate(owner, "slide", part);
            return Some((rel, "ppaction://hlinksldjump".into()));
        }
        let url = address(target, place)?;
        let action = match click.kind {
            9 => "ppaction://hlinkpres?slideindex=1&amp;slidetitle=",
            10 => "ppaction://hlinkfile",
            _ => "",
        };
        Some((
            parts.relate_outside(owner, "hyperlink", &url),
            action.into(),
        ))
    }
}

/// A link's target as an address. Paths from Windows become ones that every reader accepts.
pub fn address(target: &str, place: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() || target.len() > 4_096 {
        return None;
    }
    let is_drive = target.as_bytes().get(1) == Some(&b':');
    let mut out = if is_drive {
        "file:///".to_owned()
    } else if target.starts_with(r"\\") {
        "file:".to_owned()
    } else {
        String::new()
    };
    let is_path = !target.contains("://") && !target.starts_with("mailto:");
    for c in target.chars() {
        match c {
            '\\' if is_path => out.push('/'),
            ' ' => out.push_str("%20"),
            '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}' => {
                out.push_str(&format!("%{:02X}", u32::from(c)));
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    if !place.is_empty() && !target.contains('#') && !is_path {
        out.push('#');
        out.push_str(&place.replace(' ', "%20"));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_become_addresses() {
        assert_eq!(
            address(r"C:\My Files\a.doc", ""),
            Some("file:///C:/My%20Files/a.doc".into())
        );
        assert_eq!(
            address(r"\\server\a.xls", ""),
            Some("file://server/a.xls".into())
        );
        assert_eq!(address(r"..\b.ppt", "3"), Some("../b.ppt".into()));
        assert_eq!(
            address("http://example.com/a b", "part"),
            Some("http://example.com/a%20b#part".into())
        );
        assert_eq!(address(" ", "x"), None);
    }
}
