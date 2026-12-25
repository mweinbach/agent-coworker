//! Fixtures for `blood/sheet_formulas`.
//!
//! The formulas are made here from random numbers and written down with their results, so that a
//! difference names the formula that has it.

use serde_json::{Value as Json, json};

use std::fmt::Write;

use super::{expect, expect_near};
use crate::sheets::formula::parse::parse;
use crate::sheets::formula::rewrite::{
    Reader, Relocation, Shift, anchored_shift, copy_shift, delete_sheet, from_file, has_relative,
    inside_table, needs_table, quote_sheet, rename_columns, rename_sheet, rename_table,
    runs_across, structure_shift, to_file, uses_name, wrapping_shift,
};
use crate::sheets::formula::table_refs::{lose_column, narrow, plain_table, table_cells};
use crate::sheets::formula::token::{Tok, tokenize};
use crate::sheets::formula::{
    ArrayNeed, Criteria, Outcome, Scope, array_need, cells_used, compare, is_supported,
    recalculate, text_to_number,
};
use crate::sheets::model::{
    Area, DefinedName, ErrorKind, FileKind, Sheet, Table, Value, Workbook, cell_name,
};
use crate::sheets::numfmt::full_precision;

const AREA: &str = "formulas";

/// One line for each entry, which keeps differences readable.
fn lines(all: &[Json]) -> String {
    let rows: Vec<String> = all.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", rows.join(",\n"))
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// Every function and what its arguments usually are, see [`pool`]. A star repeats what is after
/// it. Functions that depend on the time or on random numbers are left out.
const FUNCTIONS: &str = "ABS:n ACOS:p ACOSH:n ACOT:n ADDRESS:iiibt AGGREGATE:ka*R AND:*b ARABIC:o \
AREAS:A ASIN:p ASINH:n ATAN:n ATAN2:nn ATANH:p AVEDEV:*R AVERAGE:*R AVERAGEA:*A AVERAGEIF:LcR \
AVERAGEIFS:R*Lc BASE:iii BIN2DEC:B BINOM.DIST:iipb BITAND:ii BITOR:ii BITXOR:ii BYCOL:RZ BYROW:RZ \
CEILING:nn CEILING.MATH:nnb CEILING.PRECISE:nn CELL:CA CHAR:i CHOOSE:i*v CHOOSECOLS:A*j \
CHOOSEROWS:A*j CLEAN:t CODE:t COLUMN:A COLUMNS:A COMBIN:ii COMBINA:ii CONCAT:*v CONCATENATE:*v \
CONFIDENCE:pii CONFIDENCE.NORM:pni CORREL:RR COS:n COSH:n COT:n COUNT:*A COUNTA:*A COUNTBLANK:A \
COUNTIF:Lc COUNTIFS:*Lc COVAR:RR COVARIANCE.P:RR COVARIANCE.S:RR CSC:n CUMIPMT:piiiib \
CUMPRINC:piiiib DATE:Yjj DATEDIF:ddU DATEVALUE:T DAY:d DAYS:dd DAYS360:ddb DB:NNiii DDB:NNiin \
DEC2BIN:ji DEC2HEX:ji DEC2OCT:ji DECIMAL:Bi DEGREES:n DEVSQ:*R DOLLAR:nj DROP:Ajj EDATE:dj \
EFFECT:pi EOMONTH:dj ERROR.TYPE:e EVEN:n EXACT:tt EXP:n EXPAND:Aiiv EXPON.DIST:npb FACT:i \
FACTDOUBLE:i FALSE: FILTER:AKv FIND:sti FIXED:njb FLOOR:nn FLOOR.MATH:nnb FLOOR.PRECISE:nn \
FORECAST:nRR FORECAST.LINEAR:nRR FORMULATEXT:A FREQUENCY:RR FV:pinnb GCD:*i GEOMEAN:*R \
GETPIVOTDATA:tA HARMEAN:*R HEX2DEC:B HLOOKUP:tAib HOUR:d HSTACK:*A HYPERLINK:tt IF:bvv IFERROR:ev \
IFNA:ev IFS:*bv INDEX:Ajji INDIRECT:Ib INT:n INTERCEPT:RR IPMT:piiNnb IRR:Fp ISBLANK:v ISERR:e \
ISERROR:e ISEVEN:n ISFORMULA:A ISLOGICAL:v ISNA:e ISNONTEXT:v ISNUMBER:v ISO.CEILING:nn ISODD:n \
ISOWEEKNUM:d ISREF:v ISTEXT:v KURT:*R LAMBDA:xx LARGE:Rj LCM:*i LEFT:tj LEN:t LET:xvv LN:n LOG:ni \
LOG10:n LOOKUP:nRA LOWER:t MAKEARRAY:iiy MAP:RzR MATCH:nRj MAX:*R MAXA:*A MAXIFS:R*Lc MDETERM:M \
MEDIAN:*R MID:tjj MIN:*R MINA:*A MINIFS:R*Lc MINUTE:d MINVERSE:M MIRR:Fpp MMULT:MM MOD:nn MODE:*R \
MODE.SNGL:*R MONTH:d MROUND:nn MUNIT:i N:v NA: NETWORKDAYS:ddd NETWORKDAYS.INTL:ddWd NOMINAL:pi \
NORM.DIST:nnnb NORM.INV:pnn NORM.S.DIST:nb NORM.S.INV:p NORMDIST:nnnb NORMINV:pnn NORMSDIST:n \
NORMSINV:p NOT:b NPER:pNNnb NPV:p*F NUMBERVALUE:Sss OCT2DEC:B ODD:n OFFSET:Ajjii OR:*b \
PDURATION:pii PEARSON:RR PERCENTILE:Rp PERCENTILE.EXC:Rp PERCENTILE.INC:Rp PERCENTRANK:Rni \
PERCENTRANK.INC:Rni PERMUT:ii PI: PMT:piNnb POISSON.DIST:iib POWER:nn PPMT:piiNnb PRODUCT:*R \
PROPER:t PV:piNnb QUARTILE:Ri QUARTILE.EXC:Ri QUARTILE.INC:Ri QUOTIENT:nn RADIANS:n RANK:nRb \
RANK.AVG:nRb RANK.EQ:nRb RATE:iNNnbp REDUCE:nRy REPLACE:tiit REPT:tj RIGHT:tj ROMAN:i ROUND:nj \
ROUNDDOWN:nj ROUNDUP:nj ROW:A ROWS:A RRI:iNN RSQ:RR SCAN:nRy SEARCH:sti SEC:n SECOND:d \
SEQUENCE:iinn SERIESSUM:niiR SHEET:A SHEETS: SIGN:n SIN:n SINGLE:v SINH:n SKEW:*R SLN:NNi SLOPE:RR \
SMALL:Rj SORT:AjOb SORTBY:A*KO SQRT:n SQRTPI:n STANDARDIZE:nnn STDEV:*R STDEV.P:*R STDEV.S:*R \
STDEVP:*R STEYX:RR SUBSTITUTE:tsti SUBTOTAL:k*R SUM:*A SUMIF:LcR SUMIFS:R*Lc SUMPRODUCT:*K \
SUMSQ:*R SUMX2MY2:RR SUMX2PY2:RR SUMXMY2:RR SWITCH:n*nv SYD:NNii T:v TAKE:Ajj TAN:n TANH:n TEXT:nf \
TEXTAFTER:tsjbbv TEXTBEFORE:tsjbbv TEXTJOIN:sb*A TEXTSPLIT:tssbbv TIME:jjj TIMEVALUE:T TOCOL:Aib \
TOROW:Aib TRANSPOSE:A TRIM:t TRIMMEAN:Rp TRUE: TRUNC:nj TYPE:v UNICHAR:i UNICODE:t UNIQUE:Abb \
UPPER:t VALUE:S VAR:*R VAR.P:*R VAR.S:*R VARP:*R VLOOKUP:tAib VSTACK:*A WEEKDAY:di WEEKNUM:di \
WORKDAY:djd WORKDAY.INTL:djWd WRAPCOLS:Aiv WRAPROWS:Aiv XIRR:FGp XLOOKUP:vLRtja XMATCH:vLja \
XNPV:pFG XOR:*b YEAR:d YEARFRAC:ddi";

/// Whatever somebody could pass by mistake.
const ODD: &[&str] = &[
    "",
    "0",
    "-1",
    "0.5",
    "-2.5",
    "255",
    "1E9",
    "-1E9",
    "1E15",
    "1E300",
    "-1E300",
    "1E-300",
    "2958465",
    "TRUE",
    "FALSE",
    "\"\"",
    "\"a\"",
    "\"é😀b\"",
    "\"12\"",
    "\"*\"",
    "\"~\"",
    "\">1\"",
    "\"2024-02-30\"",
    "#N/A",
    "{1,2,3}",
    "{1;2}",
    "{1,2;3,4}",
    "{\"a\",TRUE;#N/A,0}",
    "A1",
    "A1:A6",
    "A1:D6",
    "A2:D2",
    "Z90:Z95",
    "F:F",
    "2:2",
    "XFD1048576",
    "LAMBDA(x,x)",
    "LAMBDA(a,b,a+b)",
    "SEQUENCE(2,3)",
    "(A1:A2,C1:C2)",
    "H1",
    "NoName",
    "Rate",
    "Data:Third!A1",
];

/// Arguments of one kind.
fn pool(kind: char) -> &'static [&'static str] {
    match kind {
        'n' => &[
            "0", "1", "2.5", "-3.7", "10", "-1", "0.1", "123.456", "B2", "C3", "1E10", "7.05",
        ],
        'N' => &["1000", "250.5", "-8000", "100000", "-300", "B4*100", "50"],
        'p' => &[
            "0.5", "0.05", "0.1", "0.99", "0.0125", "1", "0", "-0.2", "0.08/12",
        ],
        'i' => &["1", "2", "3", "4", "5", "8", "12", "16", "36", "100"],
        'j' => &["1", "2", "3", "-1", "0", "-2", "5", "14", "1.9"],
        'k' => &[
            "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "103", "109", "12", "14", "16",
        ],
        'a' => &["0", "1", "2", "5", "6", "-1", "-2"],
        'O' => &["1", "-1"],
        'b' => &["TRUE", "FALSE", "1", "0", "H2", "B2>5"],
        'Y' => &["2024", "1999", "124", "0", "1900", "9999", "2023.7"],
        'd' => &[
            "45292",
            "45351",
            "DATE(2023,12,31)",
            "36526.75",
            "61",
            "D3",
            "D5",
            "0.123456",
            "59",
            "43831.99999",
            "\"2024-03-15\"",
            "\"10:45:30\"",
            "60",
            "1",
            "0",
        ],
        't' => &[
            "\"Quarter\"",
            "\"a-b-c-b\"",
            "\"\"",
            "\"héllo😀 wörld\"",
            "\"  two  words \"",
            "A2",
            "G3",
            "\"North\"",
            "12.5",
            "\"straße ΣΑΣ\"",
            "\"O'Neil mc-donald 2nd\"",
            "TRUE",
            "\"a\tb\nc\"",
        ],
        's' => &[
            "\"b\"", "\"-\"", "\"o\"", "\" \"", "\"\"", "\"B?\"", "\",\"", "\".\"", "\"*r\"",
        ],
        'S' => &[
            "\"1,234.5\"",
            "\"$12\"",
            "\"(5)\"",
            "\"12%\"",
            "\"1e3\"",
            "\" 7 \"",
            "\"1.234,5\"",
            "\"2024-01-15\"",
            "\"10:30 PM\"",
            "\"abc\"",
            "\"1 1/2\"",
            "\"-$3.50\"",
            "\"\"",
            "8",
        ],
        'T' => &[
            "\"2024-01-15\"",
            "\"1/2/2023\"",
            "\"15 Mar 2024\"",
            "\"March 5, 2024\"",
            "\"10:30\"",
            "\"10:30:15 PM\"",
            "\"2024-01-15 18:00\"",
            "\"13/13/2024\"",
            "\"noon\"",
            "\"24:00\"",
        ],
        'o' => &[
            "\"MCMXCIV\"",
            "\"iv\"",
            "\"-XII\"",
            "\"IIII\"",
            "\"ABC\"",
            "\"\"",
            "\" mm \"",
        ],
        'B' => &[
            "\"101\"",
            "\"FF\"",
            "\"777\"",
            "1100",
            "\"1111111111\"",
            "\"7F\"",
            "\"\"",
            "\"-1\"",
        ],
        'U' => &[
            "\"Y\"", "\"M\"", "\"D\"", "\"MD\"", "\"YM\"", "\"YD\"", "\"m\"", "\"X\"",
        ],
        'W' => &[
            "1",
            "2",
            "7",
            "11",
            "17",
            "\"0000011\"",
            "\"1010101\"",
            "\"1111111\"",
            "\"00\"",
            "8",
        ],
        'C' => &[
            "\"address\"",
            "\"row\"",
            "\"col\"",
            "\"contents\"",
            "\"type\"",
            "\"width\"",
            "\"color\"",
        ],
        'I' => &[
            "\"B2\"",
            "\"Data!B2:C3\"",
            "\"'My Sheet'!A1\"",
            "\"Rate\"",
            "\"Units\"",
            "\"b9\"",
            "\"R1C1\"",
            "\"2:3\"",
        ],
        'f' => &[
            "\"0.00\"",
            "\"#,##0\"",
            "\"0%\"",
            "\"yyyy-mm-dd\"",
            "\"@\"",
            "\"0.0E+00\"",
            "\"# ?/?\"",
            "\"[h]:mm\"",
            "\"$#,##0.00;($#,##0.00)\"",
            "\"\"",
            "\"ddd, mmm d\"",
        ],
        'e' => &[
            "H1", "1/0", "NA()", "5", "\"x\"", "#REF!", "#NUM!", "SQRT(-1)", "#NAME?", "Z1",
        ],
        'v' => &[
            "1",
            "\"x\"",
            "TRUE",
            "Z1",
            "B3",
            "H1",
            "\"North\"",
            "20",
            "NA()",
            "\"\"",
            "3.25",
        ],
        'c' => &[
            "\"north\"",
            "\"n*\"",
            "\">15\"",
            "\"<>20\"",
            "20",
            "\"?????\"",
            "\"\"",
            "\"<>\"",
            "\">=n\"",
            "A3",
            "\"=\"",
            "\"~*\"",
        ],
        'L' => &["A2:A5", "B2:B5", "{1;2;3;4}", "A:A", "C2:C5", "Z1:Z4"],
        'R' => &[
            "B2:B5",
            "C2:C5",
            "F1:F4",
            "{4;1;3;9}",
            "{1,2,2,3}",
            "B2:B6",
            "F1:F3",
        ],
        'A' => &[
            "A1:C6",
            "B2:C5",
            "F1:G4",
            "A2:A6",
            "B2",
            "{1,2,3;4,5,6}",
            "H1:H3",
            "A1:D1",
            "Z1:Z3",
        ],
        'K' => &[
            "B2:B5>15",
            "{1;0;1;0}",
            "B2:B5",
            "A2:A5=\"north\"",
            "C2:C5",
            "{2;1;2;1}",
        ],
        'M' => &[
            "{1,2;3,4}",
            "{2,0,1;1,3,2;1,1,1}",
            "{5}",
            "{1,2;2,4}",
            "F1:F2",
            "{1,2,3;4,5,6}",
        ],
        'F' => &[
            "{-100,30,40,50,60}",
            "{-1000;200;300;400;500}",
            "B2:B5",
            "{-70000,12000,15000}",
            "{100,-50,-60}",
            "{1,2,3}",
        ],
        'G' => &[
            "{39448,39508,39751,39859,39904}",
            "{45292;45392;45492;45592;45692}",
            "D2:D5",
            "{40000,40100,40200}",
        ],
        'x' => &["x", "y"],
        'y' => &["LAMBDA(a,b,a+b)", "LAMBDA(a,b,a*10+b)", "LAMBDA(a,b,a&b)"],
        'z' => &[
            "LAMBDA(a,a*2)",
            "LAMBDA(a,b,a-b)",
            "LAMBDA(a,IF(a>10,a,-a))",
        ],
        'Z' => &["LAMBDA(r,SUM(r))", "LAMBDA(r,MAX(r)-MIN(r))", "LAMBDA(r,r)"],
        _ => unreachable!("{kind}"),
    }
}

fn put(sheet: &mut Sheet, address: &str, text: &str) {
    let at = Area::parse(address).unwrap();
    let cell = sheet.cell_mut(at.top, at.left);
    if let Some(formula) = text.strip_prefix('=') {
        cell.formula = Some(formula.into());
    } else if let Ok(number) = text.parse() {
        cell.value = Value::Number(number);
    } else {
        cell.value = match text {
            "TRUE" => Value::Bool(true),
            _ => ErrorKind::parse(text).map_or_else(|| Value::text(text), Value::Error),
        };
    }
}

fn sheet(name: &str, cells: &[&str]) -> Sheet {
    let mut sheet = Sheet {
        name: name.into(),
        ..Sheet::default()
    };
    for cell in cells {
        let (address, text) = cell.split_once(": ").unwrap();
        put(&mut sheet, address, text);
    }
    sheet
}

fn name(name: &str, formula: &str) -> DefinedName {
    DefinedName {
        name: name.into(),
        sheet: None,
        formula: formula.into(),
        hidden: false,
        comment: String::new(),
    }
}

/// The same workbook as `sales` in `blood/sheet_formulas/src/function_tests.blood`.
fn sales() -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    #[rustfmt::skip]
    let data = [
        "A1: Region", "B1: Units", "C1: Price", "D1: Date",
        "A2: North", "B2: 10", "C2: 2.5", "D2: 45292",
        "A3: South", "B3: 20", "C3: 1.5", "D3: 45323",
        "A4: East", "B4: 30", "C4: 4", "D4: 45352",
        "A5: north", "B5: 40", "C5: 3", "D5: 45383",
        "A6: West", "B6: text", "D6: 45413",
        "F1: 1", "F2: 3", "F3: 5", "F4: 7",
        "G1: one", "G2: three", "G3: five", "G4: seven",
        "H1: #DIV/0!", "H2: TRUE", "H3: 12",
    ];
    book.sheets = vec![
        sheet("Data", &data),
        sheet("My Sheet", &["A1: 100", "B2: =A1*2"]),
        sheet("Third", &["A1: 7"]),
    ];
    book.sheets[0].tables.push(Table {
        name: "Sales".into(),
        area: Area::parse("A1:D6").unwrap(),
        columns: ["Region", "Units", "Price", "Date"]
            .map(String::from)
            .into(),
        header_rows: 1,
        ..Table::default()
    });
    book.names = vec![name("Rate", "0.25"), name("Units", "Data!$B$2:$B$5")];
    book
}

/// Numbers with 15 digits.
fn show(value: &Value) -> String {
    match value {
        Value::Empty => String::new(),
        Value::Number(v) => full_precision(format!("{v:.14e}").parse().unwrap()),
        Value::Text(text) => format!("'{text}"),
        Value::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        Value::Error(e) => e.as_str().into(),
    }
}

/// The cells of an area, as long as there are not many, with commas and bars in between.
fn show_area(book: &Workbook, sheet: usize, area: Area) -> String {
    let mut text = match area.cells() {
        1..=16 => String::new(),
        _ => format!("{}x{} ", area.rows(), area.cols()),
    };
    for row in area.top..=area.bottom.min(area.top + 3) {
        for col in area.left..=area.right.min(area.left + 3) {
            if col > area.left {
                text.push(',');
            } else if row > area.top {
                text.push('|');
            }
            if let Some(cell) = book.sheets[sheet].cell(row, col) {
                text += &show(&cell.value);
            }
        }
    }
    text
}

/// What a formula in K21 of the first sheet gives.
fn result(formula: &str) -> String {
    let mut book = sales();
    let need = array_need(&book, (0, 20, 10), formula);
    let cell = book.sheets[0].cell_mut(20, 10);
    cell.formula = Some(formula.into());
    if need != ArrayNeed::No {
        cell.extra_mut().array = Some(Area::cell(20, 10));
        cell.extra_mut().spills = true;
    }
    let outcome: Outcome = recalculate(&mut book, Scope::All);
    let need = match need {
        ArrayNeed::No => "",
        ArrayNeed::IfLarge => "?",
        ArrayNeed::Yes => "*",
    };
    if let Some(kept) = outcome.kept.iter().find(|k| k.sheet == 0) {
        return format!("{need}kept: {}", kept.reason);
    }
    let cell = book.sheets[0].cell(20, 10).unwrap();
    let area = cell.array().unwrap_or(Area::cell(20, 10));
    format!("{need}{}", show_area(&book, 0, area))
}

/// The kinds of the arguments of a call with `count` of them.
fn kinds(signature: &str, count: usize) -> Vec<char> {
    let (fixed, repeated) = signature.split_once('*').unwrap_or((signature, ""));
    let repeated: Vec<char> = repeated.chars().collect();
    let more = (0..count).map(|i| repeated.get(i % repeated.len().max(1)));
    let all = fixed.chars().chain(more.map_while(|k| k.copied()));
    all.take(count).collect()
}

#[test]
fn functions() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut all = Vec::new();
    for entry in FUNCTIONS.split(' ') {
        let (name, signature) = entry.split_once(':').unwrap();
        assert!(is_supported(name), "{name}");
        let mut cases = Vec::new();
        let mut add = |arguments: &[&str]| {
            let arguments = arguments.join(",");
            let result = result(&format!("{name}({arguments})"));
            cases.push(json!([arguments, result]));
        };
        let most = match signature.split_once('*') {
            Some((fixed, repeated)) => fixed.len() + 2 * repeated.len(),
            None => signature.len(),
        };
        let mut least = most;
        for count in (0..=most).rev() {
            let kinds = kinds(signature, count);
            let first: Vec<&str> = kinds.iter().map(|&k| random.pick(pool(k))).collect();
            add(&first);
            // Once a function has too few arguments, one call shows it.
            if result(&format!("{name}({})", first.join(","))).contains("arguments") {
                break;
            }
            least = count;
            for _ in 0..if count == 0 { 0 } else { 3 + 6 / most } {
                let mut own: Vec<&str> = kinds.iter().map(|&k| random.pick(pool(k))).collect();
                add(&own);
                own[random.below(count)] = random.pick(ODD);
                add(&own);
            }
        }
        if least > 0 {
            let odd: Vec<&str> = (0..least).map(|_| random.pick(ODD)).collect();
            add(&odd);
        }
        let many: Vec<&str> = (0..=most).map(|_| "1").collect();
        add(&many);
        all.push(json!({"name": name, "cases": cases}));
    }
    expect_near(AREA, "functions.json", &lines(&all), 1e-13, 1e-13);
}

const NUMBERS: &[&str] = &[
    "1", "2.5", "0", "10", "1e3", ".5", "007", "1.5E-2", "3", "100",
];
const TEXTS: &[&str] = &[
    "\"a\"",
    "\"\"",
    "\"x\"\"y\"",
    "\"12\"",
    "\"North\"",
    "\"é\"",
];
const PREFIXES: &[&str] = &[
    "Third!",
    "'My Sheet'!",
    "data!",
    "Missing!",
    "[1]Data!",
    "Data:Third!",
    "'Data:My Sheet'!",
    "'It''s'!",
    "Data!",
    "Third!",
];
const NAMES: &[&str] = &[
    "Rate",
    "units",
    "NoName",
    "Data!Rate",
    "Third!Units",
    "x",
    "TRUE",
    "false",
];
const TABLES: &[&str] = &[
    "Sales[Units]",
    "Sales[[#Headers],[Units]]",
    "Sales[[Units]:[Price]]",
    "Sales[#All]",
    "sales[]",
    "Sales[@Units]",
    "[Units]",
    "Sales",
    "[@Price]",
    "Sales[[#This Row],[Units]]",
    "Sales[@]",
    "Sales[Wrong]",
    "Other[Units]",
    "Sales[[#Data],[#Totals]]",
    "Sales[[#Headers],[#Data],[Date]]",
    "Sales[@[Units]:[Date]]",
    "Sales[[#This Row],[Unit '#]]",
    "Sales['[x']]",
];
const ARRAYS: &[&str] = &["{1,2,3}", "{1;2}", "{1,\"a\";TRUE,#N/A}", "{-1,2}", "{5}"];
const SIGNS: &[&str] = &[
    "+", "-", "*", "/", "^", "&", "=", "<>", "<", "<=", ">", ">=",
];

/// Formulas made of everything that a formula can have.
impl Random {
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn cell(&mut self) -> String {
        let mut out = String::new();
        if self.chance(25) {
            out.push('$');
        }
        out.push_str(self.pick(&["A", "B", "C", "D", "F", "G", "H", "b", "K", "XFD"]));
        if self.chance(25) {
            out.push('$');
        }
        match self.below(20) {
            0 => out.push_str("1048576"),
            1 => out.push_str("21"),
            n => write!(out, "{}", n % 6 + 1).unwrap(),
        }
        out
    }

    fn reference(&mut self) -> String {
        let prefix = if self.chance(30) {
            self.pick(PREFIXES)
        } else {
            ""
        };
        let body = match self.below(10) {
            0..=5 => self.cell(),
            6..=8 => format!("{}:{}", self.cell(), self.cell()),
            _ => self
                .pick(&["B:B", "2:3", "$F:G", "$1:$1", "F:F", "3:2"])
                .to_owned(),
        };
        format!("{prefix}{body}")
    }

    fn formula(&mut self, depth: usize) -> String {
        if depth == 0 || self.chance(15) {
            return match self.below(16) {
                0..=2 => self.pick(NUMBERS).to_owned(),
                3 => self.pick(TEXTS).to_owned(),
                4..=9 => self.reference(),
                10 | 11 => self.pick(NAMES).to_owned(),
                12 | 13 => self.pick(TABLES).to_owned(),
                14 => self.pick(ARRAYS).to_owned(),
                _ => self
                    .pick(&["#N/A", "#REF!", "#DIV/0!", "TRUE", "FALSE"])
                    .to_owned(),
            };
        }
        let a = self.formula(depth - 1);
        match self.below(24) {
            0..=8 => {
                let space = if self.chance(15) { " " } else { "" };
                let sign = self.pick(SIGNS);
                format!("{a}{space}{sign}{space}{}", self.formula(depth - 1))
            }
            9 => format!("{}{a}", self.pick(&["-", "+", "@", "--", "-@"])),
            10 => format!("{a}{}", self.pick(&["%", "#", "%%"])),
            11 => format!("({a})"),
            12 => format!("({a},{})", self.formula(depth - 1)),
            13 => format!("{a} {}", self.formula(depth - 1)),
            14 => format!("{a}:{}", self.formula(depth - 1)),
            15 => format!("LET(x,{a},x+{})", self.formula(depth - 1)),
            16 => format!(
                "LAMBDA(x, y,{})({a},{})",
                self.formula(depth - 1),
                self.cell()
            ),
            17 => format!("IF({a},{},)", self.formula(depth - 1)),
            18 => format!("INDEX({a},{})", self.pick(&["1", "2,1", "0,1", "1,0", "9"])),
            19 => format!("IFERROR({a},{})", self.formula(depth - 1)),
            20 => format!("FILTER({a},{})", self.formula(depth - 1)),
            _ => {
                let name = self.pick(&[
                    "SUM",
                    "MAX",
                    "ROWS",
                    "COUNTA",
                    "CONCAT",
                    "sum",
                    "ABS",
                    "LEN",
                    "SUMPRODUCT",
                    "ISERROR",
                    "TRANSPOSE",
                    "SEQUENCE",
                    "XLOOKUP",
                    "WRONG",
                ]);
                format!("{name}({a})")
            }
        }
    }

    /// A formula with a mistake.
    fn garbled(&mut self) -> String {
        let depth = self.below(3);
        let mut text: Vec<char> = self.formula(depth).chars().collect();
        const MORE: &[&str] = &[
            "\"", "'", "[", "]", "(", ")", "{", "}", ",", ";", ":", "!", "#", "@", "$", "%", "<",
            ">", "=", " ", ".", "e", "E5", "A1", "1", "0", "é", "😀", "\u{a0}", "~", "?", "\\",
            "_", "|", "\n", "R1C1", "A1:", ":A", "XFE1", "A1048577", "A0", "1.", ".", "#N/A",
            "#REF!A1",
        ];
        for _ in 0..=self.below(3) {
            let at = self.below(text.len() + 1);
            match self.below(3) {
                0 if at < text.len() => {
                    text.remove(at);
                }
                1 if at < text.len() => {
                    text.splice(at..=at, self.pick(MORE).chars());
                }
                _ => {
                    text.splice(at..at, self.pick(MORE).chars());
                }
            }
        }
        text.into_iter().collect()
    }
}

#[test]
fn expressions() {
    let mut random = Random(0x1234_5678_9abc_def1);
    let mut all = Vec::new();
    for i in 0..2600 {
        let formula = random.formula(1 + i % 4);
        if formula.len() > 90 {
            continue;
        }
        let result = result(&formula);
        all.push(json!([formula, result]));
    }
    expect(AREA, "expressions.json", lines(&all));
}

/// A letter for each token with its end.
fn show_tokens(text: &str) -> Result<String, String> {
    let mut out = String::new();
    for token in tokenize(text)? {
        let kind = match &token.tok {
            Tok::Space => "s".to_owned(),
            Tok::Number(n) => format!("n{}:", full_precision(*n)),
            Tok::Text(_) => "t".to_owned(),
            Tok::Bool(_) => "b".to_owned(),
            Tok::Error(_) => "e".to_owned(),
            Tok::Reference(_, r) => format!("r{r}:"),
            Tok::Name(..) => "N".to_owned(),
            Tok::Function(_) => "f".to_owned(),
            Tok::Table(..) => "T".to_owned(),
            Tok::Operator(_) => "o".to_owned(),
            Tok::Open => "(".to_owned(),
            Tok::Close => ")".to_owned(),
            Tok::Comma => ",".to_owned(),
            Tok::Semicolon => ";".to_owned(),
            Tok::OpenBrace => "{".to_owned(),
            Tok::CloseBrace => "}".to_owned(),
        };
        write!(out, "{kind}{} ", token.span.end).unwrap();
    }
    Ok(out)
}

#[test]
fn tokens() {
    let mut random = Random(0xfeed_beef_0123_4567);
    let mut all = Vec::new();
    for i in 0..2200 {
        let text = if i % 5 == 0 {
            random.formula(3)
        } else {
            random.garbled()
        };
        if text.len() > 60 {
            continue;
        }
        let read = parse(&text).err().unwrap_or_default();
        all.push(json!([text, show_tokens(&text).unwrap_or_default(), read]));
    }
    expect(AREA, "tokens.json", lines(&all));
}

/// Formulas with what `change` makes of them, or null when that is the same.
fn changes(random: &mut Random, count: usize, change: impl Fn(&str) -> String) -> Vec<Json> {
    let mut all = Vec::new();
    while all.len() < count {
        let depth = 1 + random.below(3);
        let formula = random.formula(depth);
        if formula.len() > 60 {
            continue;
        }
        let new = change(&formula);
        all.push(if new == formula {
            json!([formula, null])
        } else {
            json!([formula, new])
        });
    }
    all
}

fn yes(is_so: bool) -> String {
    if is_so { "yes" } else { "no" }.to_owned()
}

#[test]
#[rustfmt::skip]
fn rewrites() {
    let mut random = Random(0x0bad_cafe_dead_10cc);
    let mut all = Vec::new();
    let mut add = |what: &str, parameters: Json, cases: Vec<Json>| {
        all.push(json!({"what": what, "with": parameters, "cases": cases}));
    };
    for (rows, cols) in [(1, 0), (0, 1), (-2, -1), (1_048_570, 3), (5, -16_000)] {
        add("copy", json!([rows, cols]), changes(&mut random, 40, |f| copy_shift(f, rows, cols)));
        add("wrap", json!([rows, cols]), changes(&mut random, 40, |f| wrapping_shift(f, rows, cols)));
    }
    let sheets = ["Data", "My Sheet", "Third"].map(str::to_owned);
    for _ in 0..24 {
        let shift = Shift {
            columns: random.chance(50),
            at: random.below(7) as u32,
            count: 1 + random.below(4) as u32,
            delete: random.chance(60),
        };
        let sheet = random.pick(&["Data", "Third", "my sheet"]);
        let own = random.chance(60);
        let with = json!([shift.columns, shift.at, shift.count, shift.delete, sheet, own]);
        add("structure", with, changes(&mut random, 40, |f| structure_shift(f, sheet, own, shift)));
        let old = (random.below(6) as u32, random.below(6) as u32);
        let new = Area::new(old, (old.0 + 3, old.1 + 2));
        if let Some(new) = shift.area(new).filter(|_| shift.delete) {
            let with = json!([shift.columns, shift.at, shift.count, old.0, old.1, new.to_string()]);
            add("anchored", with, changes(&mut random, 20, |f| anchored_shift(f, "Data", shift, old, new)));
        }
        let from = Area::new((random.below(4) as u32, random.below(4) as u32), (random.below(6) as u32, random.below(6) as u32));
        let (down, right) = if random.chance(40) { (random.below(5) as u32, 0) } else { (random.below(4) as u32, random.below(4) as u32) };
        let to = Area::new((down, right + from.left * u32::from(right == 0)), (down + from.rows() - 1, right + from.left * u32::from(right == 0) + from.cols() - 1));
        let (from_sheet, to_sheet) = (random.pick(&["Data", "Data", "My Sheet"]), random.pick(&["Data", "Data", "Third"]));
        let reader = Reader {
            sheet: [Some("Data"), Some("Third"), Some("My Sheet"), None][random.below(4)],
            moves: random.chance(40),
            spread: if random.chance(20) { (random.below(4) as u32, random.below(3) as u32) } else { (0, 0) },
        };
        let relocation = Relocation { from_sheet, to_sheet, from, to, local_names: &["Rate".to_owned()] };
        let with = json!([from_sheet, to_sheet, from.to_string(), to.to_string(), reader.sheet, reader.moves, reader.spread.0, reader.spread.1]);
        add("follow", with, changes(&mut random, 40, |f| relocation.follow(f, reader)));
    }
    for (old, new) in [("Data", Some("New")), ("my sheet", Some("It's 5")), ("Third", None), ("Data", None)] {
        add("rename_sheet", json!([old, new]), changes(&mut random, 50, |f| rename_sheet(f, old, new)));
    }
    for (place, sheet) in sheets.iter().enumerate() {
        add("delete_sheet", json!([sheet]), changes(&mut random, 50, |f| delete_sheet(f, sheet, &sheets)));
        add("runs_across", json!([place]), changes(&mut random, 40, |f| yes(runs_across(f, place, &sheets))));
    }
    add("rename_table", json!(["sales", "New"]), changes(&mut random, 50, |f| rename_table(f, "sales", "New")));
    let renamed = [("units", "Pieces"), ("Price", "In $ [x]"), ("[x]", "y"), ("Unit #", "Unit")]
        .map(|(a, b)| (a.to_owned(), b.to_owned()));
    for own in [true, false] {
        add("rename_columns", json!([own]), changes(&mut random, 120, |f| rename_columns(f, "Sales", own, &renamed)));
    }
    add("uses_name", json!(["Sales"]), changes(&mut random, 40, |f| yes(uses_name(f, "Sales"))));
    add("uses_name", json!(["Rate"]), changes(&mut random, 40, |f| yes(uses_name(f, "Rate"))));
    add("has_relative", json!([]), changes(&mut random, 60, |f| yes(has_relative(f))));
    add("needs_table", json!([]), changes(&mut random, 60, |f| yes(needs_table(f))));
    add("inside_table", json!([]), changes(&mut random, 80, |f| inside_table(f, "Sales")));
    add("lose_column", json!(["units"]), changes(&mut random, 80, |f| lose_column(f, "sales", "units")));
    for col in [1, 2] {
        add("narrow", json!([0, 5, col, true]), changes(&mut random, 60, |f| narrow(f, "Data", true, (0, 5), col)));
        add("narrow", json!([1, 3, col, false]), changes(&mut random, 60, |f| narrow(f, "Data", false, (1, 3), col)));
    }
    let place = |columns: &str| (columns.len() < 9).then(|| format!("<{columns}>"));
    add("plain_table", json!([]), changes(&mut random, 80, |f| plain_table(f, "Sales", place)));
    for table in [None, Some("Sales")] {
        add("to_file", json!([table]), changes(&mut random, 250, |f| to_file(f, table)));
    }
    add("round_trip", json!([]), changes(&mut random, 150, |f| from_file(&to_file(f, Some("Sales")))));
    // What nobody writes, such as prefixes in odd places.
    let odd = |f: &str| {
        let f = to_file(f, None).replace("sum(", "_xlfn.SUM(").replace("ABS(", "_xlfn.ANCHORARRAY(");
        f.replace("LEN(", "_xlfn.SINGLE(").replace("MAX(", "_xlfn._xlws.SORT(").replace("Rate", "_xlpm.r")
    };
    add("from_odd_file", json!([]), changes(&mut random, 400, |f| from_file(&odd(f))));
    let mut names: Vec<Json> = Vec::new();
    for name in [
        "Data", "My Sheet", "Q1", "2024", "It's", "R1C1", "r", "C", "rc5", "R1C1x", "Récap", "TRUE", "false", "A", "XFD1", "XFE1",
        "A.1", ".a", "a.b", "", "日本", "1a", "a-b", "[x]", "Sum(", "E5", "_x", "a!b", "#REF!", "x?", "R2D2", "C3PO", "½", "x½",
    ] {
        names.push(json!([name, quote_sheet(name)]));
    }
    add("quote_sheet", json!([]), names);
    expect(AREA, "rewrites.json", lines(&all));
}

fn show_places(places: Vec<(usize, Area)>) -> String {
    let mut all: Vec<String> = places
        .iter()
        .map(|(sheet, area)| format!("{sheet}!{area}"))
        .collect();
    all.sort();
    all.dedup();
    all.join(" ")
}

#[test]
fn uses() {
    let mut random = Random(0x7777_1234_4321_9999);
    let mut book = sales();
    book.names.push(name("x", "Data!A1+Rate"));
    let key = (0, 3, 2);
    let mut all = changes(&mut random, 700, |f| {
        let need = match array_need(&book, key, f) {
            ArrayNeed::No => "",
            ArrayNeed::IfLarge => "?",
            ArrayNeed::Yes => "*",
        };
        format!("{need}{}", show_places(cells_used(&book, key, f)))
    });
    for table in TABLES {
        if let Some(at) = table.find('[') {
            let cells = table_cells(&book, key, &table[..at], &table[at..]);
            all.push(json!([table, show_places(cells.into_iter().collect())]));
        }
    }
    expect(AREA, "uses.json", lines(&all));
}

#[test]
#[rustfmt::skip]
fn values() {
    let texts = [
        "", "a", "A", "b", "é", "É", "z", "10", "9", " 5 ", "1,234.5", "12%", "$5", "(3)", "1e5", "-", "2024-01-15", "10:30", "1/2",
        "TRUE", "true", "a*", "?", "~*", "abc", "ABD", "straße", "STRASSE", "Ω", "ω", "a b", "a-b", "ab", "_a", "#N/A", ".5", "5.", "+7",
        "--7", "1 000", "\u{a0}8", "0x10", "inf", "NaN", "1e400", "1E-400", "€5", "5€", "12:00 AM", "Jan 5", "5 Jan 2024",
    ];
    let mut values: Vec<Value> = texts.iter().map(|t| Value::text(*t)).collect();
    values.extend([0.0, 1.0, -1.0, 5.0, 10.0, 0.1 + 0.2, 0.3, 45306.0, 1e300].map(Value::Number));
    values.extend([Value::Empty, Value::Bool(true), Value::Bool(false)]);
    values.extend([ErrorKind::Na, ErrorKind::Ref, ErrorKind::Value].map(Value::Error));
    let mut all = Vec::new();
    for value in &values {
        let order: String = values.iter().map(|v| match compare(value, v) {
            std::cmp::Ordering::Less => '<',
            std::cmp::Ordering::Equal => '=',
            std::cmp::Ordering::Greater => '>',
        }).collect();
        all.push(json!(["compare", show(value), order]));
    }
    for text in texts {
        let number = text_to_number(text).map_or(String::new(), |n| show(&Value::Number(n)));
        all.push(json!(["number", text, number]));
    }
    let more = [
        ">5", "<5", ">=10", "<=10", "<>10", "=10", "=a", "<>a", ">a", "<b", "=", "<>", ">", "a*", "*b", "?b", "~?", "~~", "=a*", "<>a*",
        ">a*", "*", "**", "?*", "=TRUE", "<>TRUE", ">FALSE", "=#N/A", "<>#N/A", ">1/1/2024", "=12%", "<>12%", ">$4", "= 5", "=>5", "==5", "><5",
        "a~", "~a", "[a]", "a.b",
    ];
    let mut criteria: Vec<Value> = more.iter().map(|t| Value::text(*t)).collect();
    criteria.extend(values.iter().cloned());
    for own in &criteria {
        let read = Criteria::new(own);
        let found: String = values.iter().map(|v| if read.matches(v) { '1' } else { '0' }).collect();
        all.push(json!(["criteria", show(own), found, read.is_text()]));
    }
    expect(AREA, "values.json", lines(&all));
}

/// Three sheets with this many rows and columns are filled.
const ROWS: usize = 7;
const COLS: usize = 6;

impl Random {
    fn near(&mut self, own: usize) -> String {
        let sheet = if self.chance(25) { self.below(3) } else { own };
        let prefix = if sheet == own {
            String::new()
        } else {
            format!("S{sheet}!")
        };
        let cell = |r: &mut Self| (r.below(ROWS) as u32, r.below(COLS) as u32);
        let (row, col) = cell(self);
        let first = cell_name(row, col);
        if self.chance(25) {
            let (row, col) = cell(self);
            return format!("SUM({prefix}{first}:{})", cell_name(row, col));
        }
        format!("{prefix}{first}")
    }

    fn content(&mut self, own: usize) -> String {
        match self.below(20) {
            0..=6 => self
                .pick(&["1", "2", "3.5", "-4", "TRUE", "text", "#N/A", "10"])
                .to_owned(),
            7..=11 => format!(
                "={}{}{}",
                self.near(own),
                self.pick(&["+", "*", "-", "&", ">"]),
                self.near(own)
            ),
            12 | 13 => format!(
                "=IF({}>2,{},{})",
                self.near(own),
                self.near(own),
                self.near(own)
            ),
            14 => format!("=SEQUENCE({},{})", 1 + self.below(3), 1 + self.below(2)),
            15 => format!(
                "={}:{}*2",
                self.pick(&["A1", "B2"]),
                self.pick(&["B3", "C2"])
            ),
            16 => format!(
                "={}+{}",
                self.pick(&["One", "Two", "Three"]),
                self.near(own)
            ),
            17 => format!("=IFERROR({},{})", self.near(own), self.near(own)),
            18 => format!(
                "=SUM({}#)",
                self.near(own)
                    .trim_start_matches("SUM(")
                    .split([':', ')'])
                    .next()
                    .unwrap()
            ),
            _ => format!(
                "=INDIRECT(\"{}\")",
                self.pick(&["A1", "S1!B2", "C3:C4", "Two"])
            ),
        }
    }
}

/// Puts a value or a formula in a cell, as the editor does.
fn enter(book: &mut Workbook, at: (usize, u32, u32), text: &str) {
    let (sheet, row, col) = at;
    let need = text.strip_prefix('=').map(|f| array_need(book, at, f));
    let cell = book.sheets[sheet].cell_mut(row, col);
    *cell = Default::default();
    put(&mut book.sheets[sheet], &cell_name(row, col), text);
    if need.is_some_and(|n| n != ArrayNeed::No) {
        let extra = book.sheets[sheet].cell_mut(row, col).extra_mut();
        extra.array = Some(Area::cell(row, col));
        extra.spills = true;
    }
}

fn show_keys(mut keys: Vec<(usize, u32, u32)>) -> String {
    keys.sort_unstable();
    let all: Vec<String> = keys
        .iter()
        .map(|k| format!("{}!{}", k.0, cell_name(k.1, k.2)))
        .collect();
    all.join(" ")
}

fn show_outcome(book: &Workbook, outcome: Outcome) -> Json {
    let mut kept: Vec<String> = outcome
        .kept
        .iter()
        .map(|k| format!("{}!{} {}", k.sheet, cell_name(k.row, k.col), k.reason))
        .collect();
    kept.sort();
    let mut sheets = Vec::new();
    for (at, sheet) in book.sheets.iter().enumerate() {
        let mut text = String::new();
        for row in 0..12 {
            for col in 0..10 {
                let Some(cell) = sheet.cell(row, col) else {
                    continue;
                };
                let array = cell.array().map_or(String::new(), |a| format!("[{a}]"));
                let value = show(&book.sheets[at].cell(row, col).unwrap().value);
                if !value.is_empty() || !array.is_empty() {
                    write!(text, "{}{array} {value}; ", cell_name(row, col)).unwrap();
                }
            }
        }
        sheets.push(text);
    }
    json!([show_keys(outcome.changed), kept, sheets])
}

#[test]
fn workbooks() {
    let mut random = Random(0x5151_aaaa_0f0f_3333);
    let mut all = Vec::new();
    for _ in 0..70 {
        let mut book = Workbook::new(FileKind::Xlsx);
        book.sheets = (0..3).map(|n| sheet(&format!("S{n}"), &[])).collect();
        let names = [
            (
                "One",
                format!("S0!${}+1", random.pick(&["A$1", "B$2", "C$3"])),
            ),
            (
                "Two",
                random
                    .pick(&["S1!$A$1:$B$2", "SUM(S0!$A$1:$C$3)", "One*2", "Three"])
                    .to_owned(),
            ),
            ("Three", random.pick(&["Two+1", "S2!A1", "5"]).to_owned()),
        ];
        book.names = names.iter().map(|(n, f)| name(n, f)).collect();
        let mut cells = Vec::new();
        for _ in 0..14 + random.below(30) {
            let at = (
                random.below(3),
                random.below(ROWS) as u32,
                random.below(COLS) as u32,
            );
            let text = random.content(at.0);
            enter(&mut book, at, &text);
            cells.push(json!([at.0, cell_name(at.1, at.2), text]));
        }
        let outcome = recalculate(&mut book, Scope::All);
        let mut steps = vec![json!({"cells": cells, "made": show_outcome(&book, outcome)})];
        for _ in 0..3 {
            let mut cells = Vec::new();
            let mut places = Vec::new();
            for _ in 0..1 + random.below(2) {
                let at = (
                    random.below(3),
                    random.below(ROWS) as u32,
                    random.below(COLS) as u32,
                );
                let is_free = book.sheets[at.0]
                    .rows
                    .iter()
                    .flat_map(|(_, row)| row.cells.iter())
                    .all(|(_, c)| c.array().is_none_or(|a| !a.contains(at.1, at.2)));
                if !is_free {
                    continue;
                }
                let text = random.content(at.0);
                enter(&mut book, at, &text);
                cells.push(json!([at.0, cell_name(at.1, at.2), text]));
                places.push((at.0, Area::cell(at.1, at.2)));
            }
            let outcome = recalculate(&mut book, Scope::Changed(&places));
            steps.push(json!({"cells": cells, "made": show_outcome(&book, outcome)}));
        }
        all.push(json!({"names": names, "steps": steps}));
    }
    expect(AREA, "workbooks.json", lines(&all));
}

/// Prints how long 200,000 formulas take, to compare with `blood bench -k sheet_formulas`:
/// `cargo test --release -p cowork-office blood_interop::formulas::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    let rows = 20_000u32;
    let mut book = Workbook::new(FileKind::Xlsx);
    book.sheets = vec![sheet("Data", &[])];
    for row in 0..rows {
        let n = row + 1;
        for (col, value) in [n, n * 7 % 100, n * 13 % 17].into_iter().enumerate() {
            book.sheets[0].cell_mut(row, col as u32).value = Value::Number(value.into());
        }
        let formulas = [
            format!("A{n}+B{n}*C{n}"),
            format!("D{n}*1.1+$A$1"),
            format!("IF(E{n}>100,E{n}-100,E{n}/2)"),
            format!("SUM(A{n}:F{n})"),
            format!("ROUND(G{n}/3,2)"),
            format!("G{n}-H{n}"),
            format!("IF(A{n}=\"\",0,LEFT(\"abc\",2)&B{n})"),
            format!("VLOOKUP(A{n},$A$1:$C$20000,3,FALSE)"),
            if row == 0 {
                "D1".into()
            } else {
                format!("L{row}+D{n}")
            },
            format!("COUNTIF(B$1:B$100,B{n})"),
        ];
        for (col, formula) in formulas.into_iter().enumerate() {
            book.sheets[0].cell_mut(row, col as u32 + 3).formula = Some(formula.as_str().into());
        }
    }
    let time = |what: &str, run: &mut dyn FnMut()| {
        let best = (0..5).map(|_| {
            let start = std::time::Instant::now();
            run();
            start.elapsed()
        });
        println!("{what}: {:?}", best.min().unwrap());
    };
    time("calculate all", &mut || {
        assert_eq!(recalculate(&mut book, Scope::All).calculated, 200_000);
    });
    let mut value = 0.0;
    for (what, row) in [
        ("change a cell at the end", rows - 1),
        ("change a cell at the start", 0),
    ] {
        time(what, &mut || {
            value += 1.0;
            book.sheets[0].cell_mut(row, 1).value = Value::Number(value);
            recalculate(&mut book, Scope::Changed(&[(0, Area::cell(row, 1))]));
        });
    }
    let all: Vec<String> = book.sheets[0]
        .rows
        .iter()
        .flat_map(|(_, row)| row.cells.iter())
        .filter_map(|(_, cell)| cell.formula.as_ref().map(|f| f.to_string()))
        .collect();
    assert_eq!(all.len(), 200_000);
    let shift = |at| Shift {
        columns: false,
        at,
        count: 2,
        delete: false,
    };
    let mut total = 0;
    let mut each = |what: &str, run: &dyn Fn(&str) -> String| {
        time(what, &mut || {
            total += all.iter().map(|f| run(f).len()).sum::<usize>()
        });
    };
    each("insert rows at the start", &|f| {
        structure_shift(f, "Data", true, shift(10))
    });
    each("insert rows at the end", &|f| {
        structure_shift(f, "Data", true, shift(19_999))
    });
    each("copy", &|f| copy_shift(f, 3, 1));
    each("rename a sheet", &|f| rename_sheet(f, "Other", Some("New")));
    each("to a file", &|f| to_file(f, None));
    each("from a file", &|f| from_file(f));
    println!("{total}");
}
