//! The functions of the language, by name.

mod dates;
mod information;
mod math;
mod objects;
mod text;

use super::eval::Args;
use super::fault::{Fault, Res};
use super::machine::Machine;
use super::value::Value;

pub use information::short;
pub use objects::{dictionary, get as object_get, put as object_put};

type Run = fn(&mut Machine<'_>, &[Value]) -> Res;

struct Function {
    name: &'static str,
    /// The names of the parameters. A question mark is after those that can be left out, and
    /// `...` takes any number of values.
    parameters: &'static str,
    run: Run,
}

const fn function(name: &'static str, parameters: &'static str, run: Run) -> Function {
    Function {
        name,
        parameters,
        run,
    }
}

const TABLES: [&[Function]; 4] = [text::TABLE, math::TABLE, dates::TABLE, information::TABLE];

/// Functions that get objects as they are, and not the values of their default members.
const KEEP_OBJECTS: [&str; 9] = [
    "isobject",
    "typename",
    "array",
    "choose",
    "switch",
    "iif",
    "callbyname",
    "ismissing",
    "isarray",
];

/// Functions that reach outside of the workbook, with what they would do.
const REFUSED: [(&str, &str); 33] = [
    ("shell", "start programs (Shell)"),
    ("getobject", "use other programs (GetObject)"),
    ("sendkeys", "press keys (SendKeys)"),
    ("appactivate", "switch to other programs (AppActivate)"),
    ("environ", "read the settings of the computer (Environ)"),
    ("getsetting", "use the registry (GetSetting)"),
    ("getallsettings", "use the registry (GetAllSettings)"),
    ("savesetting", "use the registry (SaveSetting)"),
    ("deletesetting", "use the registry (DeleteSetting)"),
    ("dir", "look for files (Dir)"),
    ("curdir", "look for files (CurDir)"),
    ("chdir", "use folders (ChDir)"),
    ("chdrive", "use folders (ChDrive)"),
    ("mkdir", "make folders (MkDir)"),
    ("rmdir", "delete folders (RmDir)"),
    ("kill", "delete files (Kill)"),
    ("filecopy", "copy files (FileCopy)"),
    ("filelen", "read files (FileLen)"),
    ("filedatetime", "read files (FileDateTime)"),
    ("getattr", "read files (GetAttr)"),
    ("setattr", "change files (SetAttr)"),
    ("freefile", "open files (FreeFile)"),
    ("eof", "read files (EOF)"),
    ("lof", "read files (LOF)"),
    ("loc", "read files (Loc)"),
    ("reset", "close files (Reset)"),
    ("loadpicture", "read files (LoadPicture)"),
    ("strptr", "use memory addresses (StrPtr)"),
    ("varptr", "use memory addresses (VarPtr)"),
    ("objptr", "use memory addresses (ObjPtr)"),
    ("load", "show forms (Load)"),
    ("unload", "show forms (Unload)"),
    ("macscript", "run scripts (MacScript)"),
];

fn all() -> impl Iterator<Item = &'static Function> {
    TABLES.iter().flat_map(|table| table.iter())
}

/// The place of a function in the tables.
pub fn find(name: &str) -> Option<u16> {
    let names = all().map(|f| f.name).chain(REFUSED.iter().map(|r| r.0));
    names
        .into_iter()
        .position(|n| n == name)
        .map(|at| at as u16)
}

pub fn call(machine: &mut Machine<'_>, at: u16, args: &Args) -> Res {
    let Some(function) = all().nth(at as usize) else {
        let refused = REFUSED[at as usize - all().count()];
        return machine.refuse(refused.1);
    };
    let keeps_objects = KEEP_OBJECTS.contains(&function.name);
    let mut values = if function.parameters == "..." {
        args.all().to_vec()
    } else if function.parameters.is_empty() {
        args.bind_list(&[])?
    } else {
        let names: Vec<&str> = function.parameters.split(',').collect();
        let plain: Vec<&str> = names.iter().map(|n| n.trim_end_matches('?')).collect();
        let values = args.bind_list(&plain)?;
        for (value, name) in values.iter().zip(&names) {
            if value.is_missing() && !name.ends_with('?') {
                return Err(Fault::with(
                    449,
                    format!("{} needs the argument \"{name}\".", function.name),
                ));
            }
        }
        values
    };
    if !keeps_objects {
        for value in &mut values {
            if matches!(value, Value::Object(_)) {
                *value = machine.plain(value.clone())?;
            }
        }
    }
    (function.run)(machine, &values)
}

/// Classes that programs offer to macros, and that are not available here.
pub fn is_refused_class(name: &str) -> bool {
    [
        "filesystemobject",
        "textstream",
        "file",
        "folder",
        "drive",
        "wshshell",
        "connection",
        "recordset",
        "command",
        "stream",
        "xmlhttp",
        "xmlhttp60",
        "serverxmlhttp",
        "winhttprequest",
        "domdocument",
        "domdocument60",
        "internetexplorer",
        "htmldocument",
        "regexp",
        "document",
        "mailitem",
        "presentation",
        "database",
        "userform",
        "commandbar",
        "commandbarbutton",
        "commandbarcontrol",
        "vbproject",
        "vbcomponent",
        "filedialog",
        "querytable",
        "oleobject",
        "dataobject",
        "iunknown",
        "ipicturedisp",
        "stdpicture",
        "paragraphs",
    ]
    .contains(&name)
}

/// The day of the year and the week of the year, for Format.
pub fn week_parts(serial: f64) -> (i32, i32) {
    (dates::day_of_year(serial), dates::week(serial, 0, 1))
}

/// The text of an argument, or a default when it is left out.
fn text_or(value: &Value, default: &str) -> Res<String> {
    match value {
        Value::Missing => Ok(default.to_owned()),
        value => super::convert::to_text(value).map(|t| t.to_string()),
    }
}

/// The whole number of an argument, or a default when it is left out.
fn long_or(value: &Value, default: i32) -> Res<i32> {
    match value {
        Value::Missing => Ok(default),
        value => super::convert::to_long(value),
    }
}
