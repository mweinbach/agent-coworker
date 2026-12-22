//! The lines of a module that the VBA editor hides. They hold its name, how a class can be used,
//! and descriptions and keyboard shortcuts of its procedures.

const CLASS: &str = r#"VB_Base = "0{FCFB3D2A-A0FA-1068-A738-08002B3371B5}""#;

/// Whether the VBA editor hides a line.
pub fn is_hidden(line: &str) -> bool {
    let line = line.trim_start().to_ascii_lowercase();
    line.starts_with("attribute ") && line.contains('=') && line.contains("vb_")
}

/// What a hidden line is about: `Hello` in `Attribute Hello.VB_Description = "…"`, or nothing for
/// the module itself.
fn member(line: &str) -> Option<String> {
    let name = line.trim().get("attribute ".len()..)?.split('=').next()?;
    let (member, _) = name.split_once('.')?;
    Some(member.trim().to_lowercase())
}

/// The text that the VBA editor shows. A file that was exported from it starts with more lines
/// that are not code.
pub fn shown(source: &str) -> String {
    let is_end = |line: &str| line.trim().eq_ignore_ascii_case("END");
    let head = match source.lines().position(is_end) {
        Some(end) if source.starts_with("VERSION ") => end + 1,
        _ => 0,
    };
    let lines = source.lines().skip(head);
    let lines: Vec<&str> = lines.filter(|line| !is_hidden(line)).collect();
    lines.join("\n")
}

/// The first words of a line of code, in lower case, without texts and comments.
fn words(line: &str) -> Vec<String> {
    let mut code = String::new();
    let mut is_text = false;
    for c in line.chars() {
        match c {
            '"' => is_text = !is_text,
            '\'' if !is_text => break,
            _ if is_text => {}
            _ => code.push(c),
        }
    }
    let split = code.split(|c: char| !c.is_alphanumeric() && c != '_');
    let words = split.filter(|word| !word.is_empty() && *word != "_");
    words.map(str::to_lowercase).collect()
}

/// What a line of code declares.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Declared {
    /// What kind of procedure, and its name.
    Procedure(String, String),
    /// Variables, among other words.
    Variables(Vec<String>),
}

fn declared(line: &str) -> Option<Declared> {
    let words = words(line);
    let is_modifier = |word: &str| {
        matches!(
            word,
            "public" | "private" | "friend" | "static" | "global" | "dim"
        )
    };
    let start = words.iter().position(|word| !is_modifier(word))?;
    let (kind, name) = match (&*words[start], &words[start + 1..]) {
        (kind @ ("sub" | "function"), [name, ..]) => (kind.to_owned(), name),
        ("property", [kind, name, ..]) => (format!("property {kind}"), name),
        _ if start > 0 => return Some(Declared::Variables(words)),
        _ => return None,
    };
    Some(Declared::Procedure(kind, name.clone()))
}

impl Declared {
    fn names(&self, member: &str) -> bool {
        match self {
            Self::Procedure(_, name) => name == member,
            Self::Variables(words) => words.iter().any(|word| word == member),
        }
    }

    /// Whether a declaration in changed code is this one, which had a hidden line about `member`.
    fn is_same(&self, new: &Self, member: &str) -> bool {
        match (self, new) {
            (Self::Procedure(..), Self::Procedure(..)) => self == new,
            (Self::Variables(_), Self::Variables(_)) => new.names(member),
            _ => false,
        }
    }
}

/// The lines of code, with those that go on in the next line put together.
fn statements<'a>(lines: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut goes_on = false;
    for line in lines {
        match out.last_mut() {
            Some(last) if goes_on => last.push(line),
            _ => out.push(vec![line]),
        }
        let end = line.trim_end().strip_suffix('_');
        goes_on = end.is_some_and(|text| text.ends_with([' ', '\t']));
    }
    out
}

/// Puts changed code between the hidden lines of the old text. A hidden line about a procedure or
/// a variable stays with it, and goes when that is gone.
pub fn merge(old: &str, code: &str) -> String {
    let lines: Vec<&str> = old.lines().collect();
    let own = lines.iter().filter(|line| is_hidden(line));
    let header: Vec<&str> = own.filter(|l| member(l).is_none()).copied().collect();
    build(&header, &lines, code)
}

/// The text of a new module. Hidden lines in the code count, so exported code keeps its meaning.
pub fn new(name: &str, is_class: bool, code: &str) -> String {
    let lines: Vec<&str> = code.lines().collect();
    let own = lines
        .iter()
        .filter(|line| is_hidden(line) && member(line).is_none());
    let mut own: Vec<&str> = own.map(|line| line.trim()).collect();
    let mut take = |key: &str| {
        let at = own
            .iter()
            .position(|line| words(line).contains(&key.to_lowercase()))?;
        Some(own.remove(at).to_owned())
    };
    take("VB_Name");
    let mut header = vec![format!("Attribute VB_Name = \"{name}\"")];
    if is_class {
        header.push(take("VB_Base").unwrap_or_else(|| format!("Attribute {CLASS}")));
        for key in [
            "VB_GlobalNameSpace",
            "VB_Creatable",
            "VB_PredeclaredId",
            "VB_Exposed",
            "VB_TemplateDerived",
            "VB_Customizable",
        ] {
            header.push(take(key).unwrap_or_else(|| format!("Attribute {key} = False")));
        }
    }
    let header: Vec<&str> = header.iter().map(String::as_str).chain(own).collect();
    build(&header, &lines, code)
}

/// The same text with another name for the module.
pub fn renamed(source: &str, name: &str) -> String {
    let is_name = |line: &str| {
        is_hidden(line) && member(line).is_none() && words(line).contains(&"vb_name".to_owned())
    };
    let title = format!("Attribute VB_Name = \"{name}\"");
    let others = source.lines().filter(|line| !is_name(line));
    let lines: Vec<&str> = [&*title].into_iter().chain(others).collect();
    lines.join("\r\n") + "\r\n"
}

/// `source` is where the hidden lines about members come from.
fn build(header: &[&str], source: &[&str], code: &str) -> String {
    // Each hidden line with the declaration before it.
    let mut members: Vec<(Declared, String, &str)> = Vec::new();
    let mut before: Vec<Declared> = Vec::new();
    for statement in statements(source) {
        let [line, ..] = statement[..] else { continue };
        if !is_hidden(line) {
            before.extend(declared(&statement.join(" ")));
        } else if let Some(member) = member(line)
            && let Some(owner) = before.iter().rev().find(|d| d.names(&member))
        {
            members.push((owner.clone(), member, line));
        }
    }
    let code = shown(code);
    let lines: Vec<&str> = code.lines().collect();
    let mut out: Vec<&str> = header.to_vec();
    for statement in statements(&lines) {
        let own = (!members.is_empty()).then(|| declared(&statement.join(" ")));
        out.extend(&statement);
        let Some(own) = own.flatten() else { continue };
        members.retain(|(owner, member, line)| {
            let is_here = owner.is_same(&own, member);
            if is_here {
                out.push(line);
            }
            !is_here
        });
    }
    out.join("\r\n") + "\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "Attribute VB_Name = \"Person\"\r\nAttribute VB_PredeclaredId = True\r\nPublic WithEvents App As Object, Other As Long\r\nAttribute App.VB_VarHelpID = -1\r\nPublic Property Get Item(ByVal _\r\n    at As Long)\r\nAttribute Item.VB_UserMemId = 0\r\nEnd Property\r\nPublic Property Let Item(at As Long, v)\r\nAttribute Item.VB_Description = \"a = 'b'\"\r\nEnd Property\r\nSub Gone()\r\nAttribute Gone.VB_ProcData.VB_Invoke_Func = \"q\\n14\"\r\nEnd Sub\r\n";

    #[test]
    fn hidden_lines_stay_with_what_they_are_about() {
        assert_eq!(merge(OLD, &shown(OLD)), OLD);
        let code = "' Sub Item()\nPublic x\nPublic WithEvents app As Object\nPublic Property Let ITEM(at As Long, v)\nItem = \"Sub Gone()\"\nEnd Property\nPublic Property Get Item(ByVal at As Long)\nEnd Property\nAttribute VB_Name = \"Other\"\nAttribute Item.VB_UserMemId = 5";
        let new = merge(OLD, code);
        let expected = "Attribute VB_Name = \"Person\"\r\nAttribute VB_PredeclaredId = True\r\n' Sub Item()\r\nPublic x\r\nPublic WithEvents app As Object\r\nAttribute App.VB_VarHelpID = -1\r\nPublic Property Let ITEM(at As Long, v)\r\nAttribute Item.VB_Description = \"a = 'b'\"\r\nItem = \"Sub Gone()\"\r\nEnd Property\r\nPublic Property Get Item(ByVal at As Long)\r\nAttribute Item.VB_UserMemId = 0\r\nEnd Property\r\n";
        assert_eq!(new, expected);
    }

    #[test]
    fn exported_files_become_modules() {
        let exported = "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\nAttribute VB_Name = \"Old\"\nAttribute VB_PredeclaredId = True\nFunction Item()\nAttribute Item.VB_UserMemId = 0\nEnd Function";
        let new = new("Person", true, exported);
        assert!(
            new.starts_with("Attribute VB_Name = \"Person\"\r\n"),
            "{new}"
        );
        assert_eq!(new.matches("VB_PredeclaredId").count(), 1);
        assert!(new.contains("VB_PredeclaredId = True") && new.contains("VB_Exposed = False"));
        assert!(!new.contains("VERSION") && !new.contains("MultiUse") && !new.contains("Old"));
        assert!(
            new.ends_with("Function Item()\r\nAttribute Item.VB_UserMemId = 0\r\nEnd Function\r\n"),
            "{new}"
        );
        let plain = super::new("Tools", false, "Sub A()\nEnd Sub\n");
        assert_eq!(
            plain,
            "Attribute VB_Name = \"Tools\"\r\nSub A()\r\nEnd Sub\r\n"
        );
        assert_eq!(renamed(&plain, "Kit"), plain.replace("Tools", "Kit"));
    }
}
