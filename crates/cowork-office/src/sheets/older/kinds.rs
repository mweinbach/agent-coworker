//! The name and the type of the new file for an older one.

use std::borrow::Cow;

use super::is_old;
use crate::sheets::package::Package;
use crate::sheets::vba::project_part;
use crate::sheets::xlsx::workbook_part;

/// The types of workbooks by the end of their name, with what Excel calls them inside.
const KINDS: [(&str, &str); 5] = [
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    ),
    (
        "xlsm",
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
    ),
    (
        "xltx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
    ),
    (
        "xltm",
        "application/vnd.ms-excel.template.macroEnabled.main+xml",
    ),
    (
        "xlam",
        "application/vnd.ms-excel.addin.macroEnabled.main+xml",
    ),
];

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains(['/', '\\']) => (stem, extension),
        _ => (path, ""),
    }
}

fn is_kind(path: &str, kinds: &[&str]) -> bool {
    let extension = split(path).1;
    kinds.iter().any(|k| extension.eq_ignore_ascii_case(k))
}

/// Whether a file of this name is a workbook that the app writes.
pub fn is_workbook(path: &str) -> bool {
    KINDS.iter().any(|(kind, _)| is_kind(path, &[kind]))
}

/// Whether a file of this name can have macros.
pub fn can_hold_macros(path: &str) -> bool {
    is_kind(path, &["xlsm", "xltm", "xlam"])
}

/// Whether the name is one of an older format.
pub fn has_old_name(path: &str) -> bool {
    is_kind(path, &["xls", "xlt", "xla", "xlsb", "ods"])
}

/// Where the new file goes: `Plan.xlsx` for `Plan.xls`, then `Plan 2.xlsx`. With macros it is
/// `Plan.xlsm`.
pub fn new_path(path: &str, number: u32, keeps_macros: bool) -> String {
    let (stem, extension) = split(path);
    let (plain, with_macros) = match extension.to_ascii_lowercase().as_str() {
        "xlt" | "xltx" | "xltm" => ("xltx", "xltm"),
        // An add-in is nothing without its macros.
        "xla" | "xlam" => ("xlsx", "xlam"),
        _ => ("xlsx", "xlsm"),
    };
    // An old workbook can have the name of a new one already.
    let suffix = if has_old_name(path) { "" } else { " converted" };
    let count = match number {
        0 | 1 => String::new(),
        n => format!(" {n}"),
    };
    let new = if keeps_macros { with_macros } else { plain };
    format!("{stem}{suffix}{count}.{new}")
}

/// Makes a workbook that came from an older file fit its new name. Its macros stay behind when
/// files of that kind have none.
pub fn fit_file_kind<'a>(bytes: &'a [u8], name: &str) -> Result<Cow<'a, [u8]>, String> {
    let wanted = KINDS.iter().find(|(kind, _)| is_kind(name, &[kind]));
    let Some((_, wanted)) = wanted.filter(|_| !is_old(bytes, name)) else {
        return Err("The new file has to end in .xlsx, or in .xlsm to keep macros.".into());
    };
    let mut package = Package::open(bytes)?;
    let main = workbook_part(&mut package)?;
    let mut is_changed = false;
    let project = project_part(&mut package)?.filter(|_| !can_hold_macros(name));
    if let Some(project) = project {
        // A signature and the like belong to the project.
        for link in package.relationships(&project)? {
            if !link.external {
                package.remove(&link.target);
            }
        }
        package.remove(&project);
        for link in package.relationships(&main)? {
            if link.kind == "vbaProject" {
                package.remove_relationship(&main, &link.id)?;
            }
        }
        is_changed = true;
    }
    if package.content_type(&main)?.as_deref() != Some(wanted) {
        package.set_content_type(&main, wanted)?;
        is_changed = true;
    }
    if is_changed {
        return package.save().map(Cow::Owned);
    }
    Ok(Cow::Borrowed(bytes))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::edit::{edit_xlsx, parse_ops};
    use crate::sheets::vba::sample::with_macros;
    use crate::sheets::vba::{ModuleKind, read_project};
    use crate::sheets::write::blank_xlsx;

    #[test]
    fn new_files_are_called_like_the_old_ones() {
        for (path, number, macros, new) in [
            ("/a.b/Plan.xls", 1, false, "/a.b/Plan.xlsx"),
            ("Plan.XLSB", 2, true, "Plan 2.xlsm"),
            ("Plan.ods", 1, false, "Plan.xlsx"),
            ("Plan.xlt", 1, true, "Plan.xltm"),
            ("Plan.xla", 1, true, "Plan.xlam"),
            ("Plan.xlsx", 3, false, "Plan converted 3.xlsx"),
            ("/a.b/Plan", 1, false, "/a.b/Plan converted.xlsx"),
        ] {
            assert_eq!(new_path(path, number, macros), new);
        }
    }

    #[test]
    fn a_workbook_takes_the_type_of_its_name() {
        let blank = blank_xlsx(&["A".to_owned()]).unwrap();
        let code = [("Module1", ModuleKind::Standard, "' a")];
        let file = with_macros(&blank, &code).unwrap();
        let cells = json!([{"op": "set", "range": "A!A1", "value": 1}]);
        let cells = parse_ops(&cells).unwrap();
        for (kind, wanted) in KINDS {
            let new = fit_file_kind(&file, &format!("a.{kind}")).unwrap();
            let mut package = Package::open(&new).unwrap();
            let main = workbook_part(&mut package).unwrap();
            assert_eq!(
                package.content_type(&main).unwrap().as_deref(),
                Some(wanted)
            );
            let keeps = can_hold_macros(&format!("a.{kind}"));
            assert_eq!(read_project(&new).unwrap().is_some(), keeps, "{kind}");
            let names = package.part_names();
            assert_eq!(names.iter().any(|n| n.contains("vba")), keeps);
            // It stays a workbook that opens and changes.
            assert!(edit_xlsx(&new, &cells).is_ok());
            assert!(matches!(
                fit_file_kind(&new, &format!("a.{kind}")).unwrap(),
                Cow::Borrowed(_)
            ));
        }
        assert!(fit_file_kind(&file, "a.xls").is_err());
        assert!(fit_file_kind(b"text", "a.xlsx").is_err());
    }
}
