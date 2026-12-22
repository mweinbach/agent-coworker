//! The code of the macros changes like everything else in a workbook, and nothing around it does.

use super::*;
use crate::sheets::convert::edit_file;
use crate::sheets::package::Package;
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{ModuleKind, parse_project, read_project};

const SIGNATURES: [(&str, &str); 2] = [
    ("xl/vbaProjectSignature.bin", "vbaProjectSignature"),
    (
        "xl/vbaProjectSignatureAgile.bin",
        "vbaProjectSignatureAgile",
    ),
];

fn book() -> Vec<u8> {
    new_book(&["Data", "Größe 2"])
}

fn change(changes: Json) -> Vec<EditOp> {
    parse_ops(&json!([{"op": "change_macros", "changes": changes}])).unwrap()
}

fn names(bytes: &[u8]) -> Vec<(String, ModuleKind)> {
    let project = read_project(bytes).unwrap().unwrap();
    let modules = project.modules.into_iter();
    modules.map(|m| (m.name, m.kind)).collect()
}

fn parts(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut package = Package::open(bytes).unwrap();
    let names = package.part_names();
    let read = |name: String| {
        let content = package.bytes(&name).unwrap().unwrap();
        (name, content)
    };
    names.into_iter().map(read).collect()
}

#[test]
fn a_change_touches_only_the_code() {
    let code = "Sub A()\nEnd Sub";
    let before = with_macros(&book(), &[("Module1", ModuleKind::Standard, code)]).unwrap();
    let ops = change(json!([
        {"action": "replace", "module": "module1", "find": "Sub A()\n", "replace": "Sub A()\n    Beep\n"},
        {"action": "add", "name": "Person", "kind": "class", "code": "Public Name"},
    ]));
    let edited = edit_xlsx(&before, &ops).unwrap();
    assert_eq!(
        edited.report.steps,
        ["Changed the code of module1. Added the module Person."]
    );
    let project = read_project(&edited.bytes).unwrap().unwrap();
    assert_eq!(project.modules[0].source, "Sub A()\n    Beep\nEnd Sub");
    let others = |bytes: &[u8]| {
        let mut parts = parts(bytes);
        parts.retain(|(name, _)| name != "xl/vbaProject.bin");
        parts
    };
    assert!(others(&before) == others(&edited.bytes));
    // A piece of text that is there twice, or not at all, is not guessed.
    for find in ["Sub", "Gone", ""] {
        let ops = change(
            json!([{"action": "replace", "module": "Module1", "find": find, "replace": "x"}]),
        );
        let refused = edit_xlsx(&before, &ops).err().unwrap();
        assert!(refused.contains("exactly once"), "{refused}");
    }
}

#[test]
fn a_signature_goes_when_the_code_changes_and_only_then() {
    let plain = with_macros(&book(), &[("Module1", ModuleKind::Standard, "' a")]).unwrap();
    let mut package = Package::open(&plain).unwrap();
    for (part, kind) in SIGNATURES {
        let content_type = format!("application/vnd.ms-office.{kind}");
        package
            .add_part(part, &content_type, b"signed".to_vec())
            .unwrap();
        let link = format!("http://schemas.microsoft.com/office/2006/relationships/{kind}");
        package
            .add_relationship("xl/vbaProject.bin", &link, part)
            .unwrap();
    }
    let signed = package.save().unwrap();
    assert!(has_signed_macros(&signed) && !has_signed_macros(&plain));
    let same = change(json!([{"action": "set", "module": "Module1", "code": "' a"}]));
    let cells = parse_ops(&json!([{"op": "set", "range": "Data!A1", "value": 1}])).unwrap();
    for ops in [same, cells] {
        assert!(has_signed_macros(&edit_xlsx(&signed, &ops).unwrap().bytes));
    }
    let ops = change(json!([{"action": "set", "module": "Module1", "code": "' b"}]));
    let edited = edit_xlsx(&signed, &ops).unwrap();
    assert!(edited.report.steps[0].contains("signature of the macros was removed"));
    assert!(!has_signed_macros(&edited.bytes));
    for (name, content) in parts(&edited.bytes) {
        assert!(!name.contains("Signature"), "{name}");
        let is_named = memchr::memmem::find(&content, b"vbaProjectSignature").is_some();
        assert!(!is_named, "{name}");
    }
}

#[test]
fn the_first_macro_makes_a_workbook_with_macros() {
    let before = book();
    let ops = change(json!([{"action": "add", "name": "Module1", "code": "Sub A()\nEnd Sub"}]));
    let refused = edit_xlsx(&before, &ops).err().unwrap();
    assert!(refused.contains(".xlsm"), "{refused}");
    let refused = edit_file(&before, "a.xlsx", "b.xltm", &ops, None)
        .err()
        .unwrap();
    assert!(refused.contains("cannot be saved as"), "{refused}");
    // Without a change to macros there is no reason for the other type.
    let cells = parse_ops(&json!([{"op": "set", "range": "Data!A1", "value": 1}])).unwrap();
    assert!(edit_file(&before, "a.xlsx", "a.xlsm", &cells, None).is_err());

    let saved = edit_file(&before, "a.xlsx", "a.xlsm", &ops, None)
        .unwrap()
        .bytes;
    use ModuleKind::{Document, Standard};
    let expected = [
        ("ThisWorkbook", Document),
        ("Sheet1", Document),
        ("Sheet2", Document),
        ("Module1", Standard),
    ];
    assert_eq!(names(&saved), expected.map(|(n, k)| (n.to_owned(), k)));
    let book = read(&saved);
    assert_eq!(book.code_name.as_deref(), Some("ThisWorkbook"));
    assert_eq!(book.sheets[1].code_name.as_deref(), Some("Sheet2"));
    let mut package = Package::open(&saved).unwrap();
    let kind = package.content_type("xl/workbook.xml").unwrap().unwrap();
    assert_eq!(kind, "application/vnd.ms-excel.sheet.macroEnabled.main+xml");
    let project = package.bytes("xl/vbaProject.bin").unwrap().unwrap();
    assert!(parse_project(&project).unwrap().is_some());
    // The next one goes into the same project.
    let ops = change(json!([{"action": "add", "name": "Module2"}]));
    let again = edit_xlsx(&saved, &ops).unwrap().bytes;
    assert_eq!(names(&again).len(), 5);
}

#[test]
fn sheets_keep_the_code_names_that_vba_takes() {
    let mut package_source = book();
    let mut package = Package::open(&package_source).unwrap();
    for (sheet, name) in [("sheet1", "Sheet2"), ("sheet2", "not a name")] {
        let part = format!("xl/worksheets/{sheet}.xml");
        let xml = package.text(&part).unwrap().unwrap();
        let at = xml.find("<sheetData").or(xml.find("<sheetViews")).unwrap();
        let at = xml[..at]
            .rfind("<sheetViews")
            .or(xml[..at].rfind("<dimension"))
            .unwrap_or(at);
        let xml = format!("{}<sheetPr codeName=\"{name}\"/>{}", &xml[..at], &xml[at..]);
        package.set(&part, xml);
    }
    package_source = package.save().unwrap();
    let ops = change(json!([{"action": "add", "name": "Module1"}]));
    let saved = edit_file(&package_source, "a.xlsx", "a.xlsm", &ops, None).unwrap();
    let names = names(&saved.bytes);
    let names: Vec<&str> = names.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["ThisWorkbook", "Sheet2", "Sheet2_1", "Module1"]);
}
