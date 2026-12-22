//! Changed code reads back as it was written, and everything around it stays.

use super::*;
use crate::vba::Storage;
use crate::vba::dir::Directory;
use crate::vba::listing::Listing;
use crate::vba::lock::protection;
use crate::vba::pack::{pack, unpack};

const ID: &str = "{917DED54-440B-4FD1-A5C1-74ACF261E600}";

/// A project as Office leaves it: with compiled code before the text and beside it, a form, and
/// lines that nobody here reads.
fn office_project(protection: &str) -> Vec<u8> {
    let plain = project_bytes(&[
        (
            "ThisWorkbook",
            ModuleKind::Document,
            "Private Sub Workbook_Open()\nEnd Sub",
        ),
        (
            "Module1",
            ModuleKind::Standard,
            "Sub Hello()\nAttribute Hello.VB_ProcData.VB_Invoke_Func = \"q\\n14\"\nEnd Sub",
        ),
        ("UserForm1", ModuleKind::Form, "Sub Click()\nEnd Sub"),
        ("Class1", ModuleKind::Class, "Public Name"),
    ])
    .unwrap();
    let mut storage = Storage::read(&plain).unwrap().unwrap();
    let encoding = encoding_rs::WINDOWS_1252;
    let mut list = Listing::read(storage.stream("PROJECT").unwrap(), encoding);
    list.rename("Class1", b"Gr\xf6\xdfe");
    let dir = unpack(storage.stream("VBA/dir").unwrap(), &mut (1 << 20)).unwrap();
    let mut dir = Directory::read(&dir).unwrap();
    dir.rename(3, "Größe", "Größe").unwrap();
    storage.rename("VBA/Class1", "VBA/Größe");
    let mut dir = dir.write();
    // Every module says that its text starts after eleven bytes.
    let offset = [0x31, 0, 4, 0, 0, 0, 0, 0, 0, 0];
    let mut at = 0;
    while let Some(found) = memchr::memmem::find(&dir[at..], &offset) {
        dir[at + found + 6] = 11;
        at += found + 1;
    }
    storage.set("VBA/dir", pack(&dir));
    let names = Directory::read(&dir).unwrap().modules();
    for name in names {
        let path = format!("VBA/{}", name.stream);
        let text = storage.stream(&path).unwrap();
        let text = [b"\x01compiled!!", text].concat();
        storage.set(&path, text);
    }
    storage.set("VBA/_VBA_PROJECT", b"compiled for one version".to_vec());
    storage.set("VBA/__SRP_0", b"more".to_vec());
    storage.set("UserForm1x", b"not of the form".to_vec());
    storage.set("PROJECTlk", b"licenses".to_vec());
    let list = encoding.decode(&list.write()).0.into_owned();
    let text = format!(
        "ID=\"{ID}\"\r\n{}Name=\"VBAProject\"\r\n{protection}\r\n[Workspace]\r\nThisWorkbook=1, 2, 3, 4, \r\nModule1=5, 6, 7, 8, Z\r\n",
        list.trim_start()
    );
    storage.set("PROJECT", encoding.encode(&text).0.into_owned());
    storage.write().unwrap()
}

fn set(module: &str, code: &str) -> CodeChange {
    CodeChange::Set {
        module: module.into(),
        code: code.into(),
    }
}

fn add(name: &str, kind: ModuleKind, code: &str) -> CodeChange {
    CodeChange::Add {
        name: name.into(),
        kind,
        code: code.into(),
    }
}

fn rename(module: &str, name: &str) -> CodeChange {
    CodeChange::Rename {
        module: module.into(),
        name: name.into(),
    }
}

fn remove(module: &str) -> CodeChange {
    CodeChange::Remove {
        module: module.into(),
    }
}

fn modules(project: &[u8]) -> Vec<(String, ModuleKind, String)> {
    let project = parse_project(project).unwrap().unwrap();
    let all = project.modules.into_iter();
    all.map(|m| (m.name, m.kind, m.source)).collect()
}

#[test]
fn a_changed_module_is_the_only_thing_that_changes() {
    let old = office_project("");
    let code = "Sub Hello()\n    MsgBox \"Größe\"\nEnd Sub\n\nSub Two()\nEnd Sub";
    let new = change_code(&old, &[set("module1", code)], None)
        .unwrap()
        .unwrap();
    let (before, after) = (modules(&old), modules(&new));
    assert_eq!(after[1].2, code);
    for at in [0, 2, 3] {
        assert_eq!(before[at], after[at]);
    }
    let old = Storage::read(&old).unwrap().unwrap();
    let new = Storage::read(&new).unwrap().unwrap();
    // The shortcut of the macro is still there, and the compiled code is not.
    let own = unpack(new.stream("VBA/Module1").unwrap(), &mut (1 << 20)).unwrap();
    let own = encoding_rs::WINDOWS_1252.decode(&own).0.into_owned();
    assert!(
        own.contains(
            "Sub Hello()\r\nAttribute Hello.VB_ProcData.VB_Invoke_Func = \"q\\n14\"\r\n    MsgBox"
        ),
        "{own}"
    );
    let compiled = [0xCC, 0x61, 0xFF, 0xFF, 0, 0, 0];
    assert_eq!(new.stream("VBA/_VBA_PROJECT"), Some(&compiled[..]));
    assert_eq!(new.stream("VBA/__SRP_0"), None);
    for same in ["PROJECT", "PROJECTlk", "UserForm1x"] {
        assert_eq!(new.stream(same), old.stream(same), "{same}");
    }
    let names = new.stream("PROJECTwm").unwrap();
    assert!(names.starts_with(b"ThisWorkbook\0T\0h\0"));
    assert!(names.ends_with(b"\xdf\0e\0\0\0\0\0"));
}

#[test]
fn the_same_code_changes_nothing() {
    let old = office_project("");
    let same: Vec<CodeChange> = modules(&old)
        .iter()
        .map(|(name, _, code)| set(name, &format!("{code}\n")))
        .collect();
    assert_eq!(change_code(&old, &same, None), Ok(None));
    assert_eq!(
        change_code(&old, &[rename("Module1", "Module1")], None),
        Ok(None)
    );
}

#[test]
fn modules_are_added_renamed_and_removed() {
    let old = office_project("");
    let changes = [
        add("Tools", ModuleKind::Standard, "Sub A()\nEnd Sub"),
        add("dir", ModuleKind::Class, "Public X"),
        rename("Größe", "Person"),
        rename("module1", "MODULE1"),
        remove("UserForm1"),
        set("tools", "Sub B()\nEnd Sub"),
    ];
    let new = change_code(&old, &changes, None).unwrap().unwrap();
    let names: Vec<_> = modules(&new).into_iter().map(|m| (m.0, m.1)).collect();
    let expected = [
        ("ThisWorkbook", ModuleKind::Document),
        ("MODULE1", ModuleKind::Standard),
        ("Person", ModuleKind::Class),
        ("Tools", ModuleKind::Standard),
        ("dir", ModuleKind::Class),
    ];
    assert_eq!(names, expected.map(|(name, kind)| (name.to_owned(), kind)));
    assert_eq!(modules(&new)[3].2, "Sub B()\nEnd Sub");
    let storage = Storage::read(&new).unwrap().unwrap();
    assert!(storage.stream("VBA/UserForm1").is_none() && storage.stream("UserForm1x").is_some());
    let list = Listing::read(
        storage.stream("PROJECT").unwrap(),
        encoding_rs::WINDOWS_1252,
    );
    let list = String::from_utf8(list.write()).unwrap();
    assert!(
        list.contains("Module=MODULE1\r\nClass=Person\r\nModule=Tools\r\nClass=dir\r\nName="),
        "{list}"
    );
    assert!(
        list.contains("ThisWorkbook=1, 2, 3, 4, \r\nMODULE1=5, 6, 7, 8, Z\r\nTools=0,"),
        "{list}"
    );
    let person = unpack(storage.stream("VBA/Person").unwrap(), &mut (1 << 20)).unwrap();
    assert!(person.starts_with(b"Attribute VB_Name = \"Person\"\r\n"));
}

#[test]
fn what_vba_does_not_allow_is_refused_with_a_reason() {
    let old = office_project("");
    let long = "x".repeat(1_024);
    for (change, reason) in [
        (add("1a", ModuleKind::Standard, ""), "Start with a letter"),
        (add("a b", ModuleKind::Standard, ""), "Start with a letter"),
        (add("Sub", ModuleKind::Standard, ""), "word of VBA"),
        (add("MODULE1", ModuleKind::Standard, ""), "already in use"),
        (
            add("vbaproject", ModuleKind::Standard, ""),
            "already in use",
        ),
        (
            add(&"a".repeat(32), ModuleKind::Standard, ""),
            "31 characters",
        ),
        (add("表", ModuleKind::Standard, ""), "cannot store"),
        (add("A", ModuleKind::Form, ""), "Only modules and classes"),
        (rename("ThisWorkbook", "A"), "belongs to the workbook"),
        (rename("UserForm1", "A"), "is a form"),
        (rename("Module1", "größe"), "already in use"),
        (remove("ThisWorkbook"), "cannot be deleted"),
        (remove("Module9"), "no module named"),
        (
            set("Module1", "Sub A()\n' 表\nEnd Sub"),
            "Line 2 has the character “表”",
        ),
        (set("Module1", &format!("\n\n{long}")), "Line 3 is too long"),
        (set("Module1", &"\n".repeat(70_000)), "65534 lines"),
    ] {
        let error = change_code(&old, &[change], None).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn a_protected_project_stays_closed_without_its_password() {
    let closed = office_project(&protection(ID, 1, Some("open me"), true));
    let change = [set("Module1", "Sub A()\nEnd Sub")];
    for (password, reason) in [
        (None, "is protected with a password"),
        (Some("Open me"), "is not the password"),
    ] {
        let error = change_code(&closed, &change, password).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let new = change_code(&closed, &change, Some("open me"))
        .unwrap()
        .unwrap();
    // It is still protected, with the same password.
    assert!(change_code(&new, &change, None).is_err());
    assert_eq!(change_code(&new, &change, Some("open me")), Ok(None));
    assert_eq!(modules(&new)[1].2, "Sub A()\nEnd Sub");
    let sealed = office_project(&protection(ID, 0, None, false));
    let error = change_code(&sealed, &change, Some("")).unwrap_err();
    assert!(error.contains("closed for everyone"), "{error}");
}

#[test]
fn a_new_project_has_the_modules_of_its_workbook() {
    let owners = [
        ("ThisWorkbook", Owner::Workbook),
        ("Sheet1", Owner::Worksheet),
        ("Chart1", Owner::Chart),
    ];
    let new = new_project(&owners).unwrap();
    let all = modules(&new);
    assert!(
        all.iter()
            .all(|m| m.1 == ModuleKind::Document && m.2.is_empty())
    );
    let names: Vec<&str> = all.iter().map(|m| m.0.as_str()).collect();
    assert_eq!(names, ["ThisWorkbook", "Sheet1", "Chart1"]);
    let hello = add("Module1", ModuleKind::Standard, "Sub Hello()\nEnd Sub");
    let new = change_code(&new, &[hello], None).unwrap().unwrap();
    assert_eq!(modules(&new).len(), 4);
    let storage = Storage::read(&new).unwrap().unwrap();
    let dir = unpack(storage.stream("VBA/dir").unwrap(), &mut (1 << 20)).unwrap();
    let count = [0x0F, 0, 2, 0, 0, 0, 4, 0];
    assert!(memchr::memmem::find(&dir, &count).is_some());
    assert!(new_project(&[("A", Owner::Workbook), ("a", Owner::Chart)]).is_err());
}

#[test]
fn damaged_projects_are_changed_or_refused_but_never_panic() {
    let good = office_project(&protection(ID, 0, None, true));
    let mut seed = 11_u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let changes = [
        set("Module1", "Sub A()\nEnd Sub"),
        add("Tools", ModuleKind::Class, "Public X"),
        rename("Größe", "Person"),
        remove("UserForm1"),
    ];
    let (mut done, mut failed) = (0, 0);
    for round in 0..2_000 {
        let mut bad = good.clone();
        for _ in 0..round % 6 {
            let at = random() % bad.len();
            bad[at] = random() as u8;
        }
        // Damage inside the packed list of modules too.
        if round % 3 == 0 {
            let mut storage = Storage::read(&good).unwrap().unwrap();
            let mut dir = unpack(storage.stream("VBA/dir").unwrap(), &mut (1 << 20)).unwrap();
            for _ in 0..=round % 4 {
                let at = random() % dir.len();
                dir[at] = random() as u8;
            }
            storage.set("VBA/dir", pack(&dir));
            bad = storage.write().unwrap();
        }
        match change_code(&bad, &changes[random() % 4..], None) {
            Ok(Some(new)) => {
                parse_project(&new).unwrap().unwrap();
                done += 1;
            }
            Ok(None) => {}
            Err(_) => failed += 1,
        }
    }
    assert!(done > 100 && failed > 100, "{done} {failed}");
}

#[test]
fn words_of_vba_are_no_names_for_procedures_and_variables() {
    let line = |code: &str| check_code(ModuleKind::Standard, code, "").map(|p| p.0);
    for (code, at) in [
        ("Dim a\n\nSub Double()\nEnd Sub", 3),
        ("Function next() As Long\nEnd Function", 1),
        ("Private Property Get Loop()\nEnd Property", 1),
        ("Sub A()\n    Dim x, String As Long\nEnd Sub", 2),
        ("Sub A(ByVal Integer As Long)\nEnd Sub", 1),
        ("Public Const Stop = 1", 1),
    ] {
        assert_eq!(line(code), Some(at), "{code}");
    }
    // Everything that Excel takes stays right.
    let good = "Private Type T
    Double As Double
    End As Long
End Type
Dim Name As String, Text$, Step, Object, Property, Date As Date, [Double] As Long
Sub Doubled(Optional ByVal Value As Double = 1, Optional Index&)
    Dim Item As New Collection, Error As Long, t As T
    t.Double = 2
    Doubled Value:=1, Index:=2
    Worksheets(1).Select
    Item.Add 1
End Sub
Sub Reset()
End Sub
Function Left(Text)
End Function";
    assert_eq!(check_code(ModuleKind::Standard, good, ""), None);
}
