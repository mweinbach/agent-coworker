//! What the tests of all older formats share.

use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;
use crate::sheets::package::Package;
use crate::sheets::vba::sample::{project_bytes_and_forms, with_macros};
use crate::sheets::vba::{
    Button, Form, Host, Limits, Message, ModuleKind, Question, extract_project, read_forms,
    run_macro,
};
use crate::sheets::write::blank_xlsx;
use crate::sheets::xml::Element;

/// The contents of a record while it grows.
#[derive(Default, Clone)]
pub struct Data(pub Vec<u8>);

impl Data {
    pub fn u8(mut self, values: &[u8]) -> Self {
        self.0.extend(values);
        self
    }

    pub fn u16(mut self, values: &[u16]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn u32(mut self, values: &[u32]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn f64(mut self, values: &[f64]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }
}

pub fn data() -> Data {
    Data::default()
}

pub fn part_of(file: &[u8], name: &str) -> Element {
    let mut package = Package::open(file).unwrap();
    package.document(name).unwrap().expect(name).root
}

/// The first element with a name anywhere inside.
pub fn find(e: &Element, name: &str) -> Element {
    let mut found = None;
    e.walk(&mut |e| {
        if found.is_none() && e.name == name {
            found = Some(e.clone());
        }
    });
    found.unwrap_or_else(|| panic!("no {name}"))
}

pub fn count(e: &Element, name: &str) -> usize {
    let mut count = 0;
    e.walk(&mut |e| count += usize::from(e.name == name));
    count
}

/// Numbers that look random and are the same each time.
pub fn noise(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed | 1;
    move |limit| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit.max(1) as u64) as usize
    }
}
/// Code that runs when a person turned macros on, and only then.
const EVENTS: &str = "Private Sub Workbook_Open()
    Worksheets(1).Unprotect
    Worksheets(1).Range(\"J1\").Value = \"opened\"
End Sub

Private Sub Workbook_SheetChange(ByVal Sh As Object, ByVal Target As Range)
    If Target.Column = 1 Then Sh.Range(\"J2\").Value = Target.Value
End Sub";

/// A `vbaProject.bin` with a macro that writes into the first cell of the first sheet.
pub fn project() -> Vec<u8> {
    let blank = blank_xlsx(&["A".to_owned()]).unwrap();
    let code = "Sub Fill()\n    Worksheets(1).Unprotect\n    Worksheets(1).Range(\"A1\").Value = 41 + 1\n    MsgBox ThisWorkbook.Name\nEnd Sub";
    let file = with_macros(
        &blank,
        &[
            ("ThisWorkbook", ModuleKind::Document, EVENTS),
            ("Module1", ModuleKind::Standard, code),
        ],
    )
    .unwrap();
    let mut package = Package::open(&file).unwrap();
    package.bytes("xl/vbaProject.bin").unwrap().unwrap()
}

#[derive(Default)]
struct Watcher(Vec<String>);

impl Host for Watcher {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.0.push(message.text);
        Some(message.buttons[message.default])
    }

    fn ask(&mut self, _: Question) -> Option<String> {
        None
    }

    fn print(&mut self, _: &str) {}

    fn is_stopped(&self) -> bool {
        false
    }
}

/// Runs the macro of [`project`] in an older file and saves what it did.
pub fn run_and_save(file: &[u8], name: &str) {
    let mut host = Watcher::default();
    let outcome = run_macro(file, name, "Fill", &mut host, Limits::ASSISTANT);
    let outcome = outcome.map_err(|f| f.to_string()).unwrap();
    assert_eq!(host.0, [name]);
    let ops = parse_ops(&outcome.ops.into()).unwrap();
    let saved = edit_file(file, name, "new.xlsm", &ops, None).unwrap();
    let book = crate::sheets::read(&saved.bytes, "new.xlsm").unwrap();
    let cell = book.sheets[0].cell(0, 0).unwrap();
    assert_eq!(cell.value.as_number(), Some(42.0));
    // The new file still has the macro, which runs there too.
    let again = run_macro(
        &saved.bytes,
        "new.xlsm",
        "Fill",
        &mut host,
        Limits::ASSISTANT,
    );
    assert!(again.is_ok());
}

#[test]
#[ignore = "writes tests/fixtures/macros.xls and macros.xlsb again"]
fn writes_the_samples() {
    let plain = include_bytes!("../../../tests/fixtures/workbook.xls");
    let file = crate::vba::tests::add_project(plain, "/_VBA_PROJECT_CUR", &project());
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    std::fs::write(format!("{folder}/macros.xls"), file).unwrap();
    let file = super::xlsb::tests::with_project(&project());
    std::fs::write(format!("{folder}/macros.xlsb"), file).unwrap();
}

#[test]
fn forms_of_an_xls_go_into_the_new_file() {
    let form = Form::new("Entry");
    let code = [("Entry", ModuleKind::Form, "")];
    let project = project_bytes_and_forms(&code, std::slice::from_ref(&form)).unwrap();
    let plain = include_bytes!("../../../tests/fixtures/workbook.xls");
    let old = crate::vba::tests::add_project(plain, "/_VBA_PROJECT_CUR", &project);
    let (new, _) = super::modern(&old, "a.xls").unwrap();
    let expected = read_forms(&project).unwrap();
    assert_eq!(expected.len(), 1);
    for file in [&old[..], &new] {
        let project = extract_project(file).unwrap().unwrap();
        let forms = read_forms(&project).unwrap();
        assert_eq!(forms, expected);
    }
}

#[test]
fn macros_of_an_xls_run_and_go_into_the_new_file() {
    let file = include_bytes!("../../../tests/fixtures/macros.xls");
    run_and_save(file, "Old.xls");
}
