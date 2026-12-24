//! Fixtures for `blood/sheet_model`.
//!
//! Long lists are made on both sides from the same random numbers, and only the hashes of the
//! results are kept.

use serde_json::{Value as Json, json};

use super::expect;
use crate::sheets::input::{Input, date_input, parse_input, parse_typed};
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::numfmt::{
    Formatted, NumberFormat, builtin_format, date_parts, full_precision, general, serial_from_date,
};

const AREA: &str = "sheet_model";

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

    /// A number of any size, and sometimes one with few digits.
    fn number(&mut self) -> f64 {
        let digits = self.next();
        let value = match self.below(4) {
            0 => f64::from_bits(digits),
            1 => (digits % 1_000_000) as f64 / 100.0,
            2 => (digits >> 11) as f64 / 1e6,
            _ => (digits % 100_000_000_000_000_000) as f64 / 1e12,
        };
        if value.is_finite() { value } else { 0.5 }
    }
}

/// FNV-1a.
struct Hash(u64);

impl Hash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn add(&mut self, text: &str) {
        for b in text.bytes().chain([0]) {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }

    fn hex(&self) -> Json {
        json!(format!("{:016x}", self.0))
    }
}

fn say(shown: &Formatted) -> String {
    let mut text = shown.text.clone();
    if let Some([r, g, b]) = shown.color {
        text.push_str(&format!("|{r},{g},{b}"));
    }
    if let Some((at, c)) = shown.fill {
        text.push_str(&format!("|{at}:{}", c as u32));
    }
    text
}

const CODES: &[&str] = &[
    "",
    "General",
    "general;-general",
    "0",
    "00",
    "00000",
    "#",
    "##",
    "#,##0",
    "#,###",
    "0,000",
    "0.0",
    "0.00",
    "0.000",
    "0.0000000000",
    "0.00000000000000000000",
    "0.#",
    "0.##",
    "0.0#",
    "0.0?",
    "#.##",
    "#.00",
    ".00",
    ".##",
    "?.??",
    "???",
    "???.???",
    "0.",
    "#,##0.00",
    "#,##0.###",
    "0%",
    "0.0%",
    "0.00%",
    "#%",
    "0%%",
    "%0",
    "%",
    "#,##0,",
    "#,##0,,",
    "0.0,",
    "0.0,,\"M\"",
    "0,.0",
    "0,.",
    "#,",
    "$#,##0.00",
    "$#,##0_);($#,##0)",
    "$#,##0.00_);[Red]($#,##0.00)",
    "[$€-407] #,##0.00",
    "[$-409]0.0",
    "[$USD] 0",
    "[$]0",
    "000-00-0000",
    "(###) ###-####",
    "#-#-#",
    "0\"x\"",
    "\\#0",
    "0\\",
    "0_",
    "0*",
    "0 \"a\" 0",
    "\"only\"",
    "\"\"",
    "-",
    "\"-\";\"-\"",
    "0.00E+00",
    "0.0E-0",
    "##0.0E+0",
    "0E+00",
    "E+0",
    "0.E+0",
    "#E+0",
    "#,##0.0E+000",
    "00.00E+00",
    "?.?E-???",
    "0E+",
    "0.0E+0E+0",
    "@",
    "@@",
    "\"<\"@\">\"",
    "0;0;0;@\"!\"",
    "#,##0;(#,##0);\"zero\";\"text: \"@",
    ";;;",
    ";",
    ";;",
    "0;",
    "0;;",
    "0;-0;;@",
    "[Red]0;[Blue]-0;[Green]0",
    "[Color3]0",
    "[Color 10]0",
    "[color56]0",
    "[Color57]0",
    "[Color0]0",
    "[yellow]General",
    "[Black]0",
    "[Purple]0",
    "[<1000]0;[<1000000]0.0,\"K\";0.0,,\"M\"",
    "[>=100][Blue]0;[Color 3]0.0",
    "[<0]\"neg \"0;0",
    "[<=-5]\"low\"0;[=0]\"nil\";0.0",
    "[=1]\"one\";[=2]\"two\";General",
    "[<>0]0.0;\"nothing\"",
    "[>1]0",
    "[> 1.5 ]0;0.0",
    "[>x]0",
    "[<-1]0;[<-0.5]0.0;0.00",
    "# ?/?",
    "# ??/??",
    "# ???/???",
    "?/?",
    "??/??",
    "# ?/2",
    "# ?/8",
    "# ??/16",
    "# ??/100",
    "# ?/0",
    "#/#",
    "0/0",
    "0 0/0",
    "# ?/?%",
    "# ?/?\" in\"",
    "# ?/12\"x\"",
    "\"a\"# ?/?",
    "?/?/?",
    "0/",
    "/0",
    "# ??????????/??????????",
    "yyyy-mm-dd",
    "yy-m-d",
    "yyy",
    "y",
    "m/d/yy h:mm",
    "m/d/yyyy",
    "dddd, mmmm d, yyyy",
    "ddd dd mmm",
    "mmmmm",
    "mmmmmm",
    "d",
    "dd",
    "ddddd",
    "aaa",
    "aaaa",
    "aa",
    "h",
    "hh",
    "h:mm",
    "hh:mm:ss",
    "h:mm AM/PM",
    "h AM/PM",
    "h:mm a/p",
    "h:mm A/P",
    "hh am/pm",
    "mm:ss",
    "mm:ss.0",
    "mm:ss.00",
    "mm:ss.000",
    "s.000000000000",
    "ss.0 \"s\"",
    "s\" \".00",
    "[h]:mm",
    "[hh]:mm:ss",
    "[mm]:ss",
    "[ss]",
    "[s].00",
    "[hhhh]",
    "[m]",
    "[h] m",
    "[$-F800]dddd, mmmm dd, yyyy",
    "[$-409]d-mmm-yy;@",
    "yyyy\"年\"m\"月\"d\"日\"",
    "bb",
    "bbbb",
    "e",
    "ee",
    "yyyy.mm.dd.",
    "d 0 #",
    "d,d%d",
    "m\"x\"s",
    "h\"x\"m",
    "hhmm",
    "mmss",
    "m h m s m",
    "yyyymmddhhmmss",
    "[Red]d mmm",
    "[<1]h:mm;d mmm",
    "0.00;[Red]-0.00;",
    "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
    "* 0",
    "0* ",
    "*-0*x",
    "é0ü",
    "😀0",
    "0 €",
    "x",
    "Gen",
    "Generalgeneral",
    "am/pm",
    "[h",
    "[",
    "]0",
    "[]0",
    "[[Red]0",
    "0]",
    "\"open",
    "0..0",
    "0.0.0",
    "#,,,.,,#",
    "%%%%0",
    "0,0,0",
    "0 , 0",
    "# # #",
    "0-0",
    "00:00",
    "0:00",
    "#\"\"/#",
    "\\0/0",
    "0\" \"/\"3\"",
    "0/\"\"",
    "0/3 3",
    "0/3?",
    "yyyyyyyyyyyy",
];

// 15 digits, as a file has them.
#[allow(clippy::approx_constant)]
const NUMBERS: &[f64] = &[
    0.0,
    1.0,
    -1.0,
    0.5,
    -0.5,
    0.05,
    1.5,
    2.5,
    -2.5,
    1.005,
    1.25,
    0.12345,
    0.999,
    0.9999999,
    9.5,
    9.96,
    12.5,
    99.99,
    100.0,
    123.456,
    -123.456,
    999.999,
    1000.0,
    1234.5,
    -1234.5678,
    12345.678,
    999960.0,
    1234567.891,
    5551234567.0,
    123456789012.0,
    1e15,
    123456789012345680.0,
    1e21,
    1.5e300,
    -1e300,
    0.001,
    0.0001234,
    1e-7,
    1.5e-300,
    0.333333333333333,
    0.142857142857143,
    3.14159265358979,
    0.0625,
    7.875,
    59.0,
    60.0,
    61.0,
    366.0,
    45000.5,
    45292.75,
    0.999999,
    0.75,
    0.000722338,
    1.5,
    -45000.25,
    2958465.99999,
    2958466.0,
    43890.123456789,
    0.30000000000000004,
];

#[test]
fn number_formats() {
    let mut codes: Vec<String> = CODES.iter().map(|c| (*c).to_owned()).collect();
    codes.extend((0..70).filter_map(|id| builtin_format(id).map(str::to_owned)));
    codes.push("0".repeat(2000));
    codes.push(format!("[{}]", "h".repeat(1022)));
    let mut all = vec![json!({ "numbers": NUMBERS })];
    for code in codes {
        let format = NumberFormat::parse(&code);
        let shown: Vec<String> = NUMBERS
            .iter()
            .map(|n| say(&format.format(&Value::Number(*n), false)))
            .collect();
        let mac = [0.0, -0.5, 1.0, 40000.25].map(|n| say(&format.format(&Value::Number(n), true)));
        all.push(json!({
            "code": code,
            "shown": if code.len() > 1000 { let mut h = Hash::new(); shown.iter().for_each(|s| h.add(s)); h.hex() } else { json!(shown) },
            "mac": if code.len() > 1000 { json!(null) } else { json!(mac) },
            "text": say(&format.format(&Value::text("é"), false)),
            "is": [format.is_date(), format.is_percent(), format.is_general(), format.is_text()],
        }));
    }
    expect(AREA, "number_formats.json", lines(&all));
}

const PARTS: &[&str] = &[
    "0", "#", "?", ".", ",", "%", "E+", "E-", "/", "1", "300", ";", "@", "General", "[h]", "[m]",
    "[s]", "[$-409]", "[Red]", "[>1]", "[<=-5]", "[", "]", "\"", "\"x\"", "\\", "_", "_)", "*",
    "* ", "y", "yyyy", "m", "mm", "mmmmm", "d", "dddd", "h", "hh", "s", "ss", ".000", "AM/PM",
    "A/P", " ", "-", "(", ")", "é", "😀", "e", "b", "g",
];

/// Whether both sides show it alike: Rust shows zeros for `0.##` of 0.001, takes a last section for
/// texts for negative numbers or zero, and leaves out the zero of `0 ?/?`. See `blood/sheet_model`.
fn is_compared(code: &str, value: f64) -> bool {
    (value == 0.0 || value.abs() >= 0.1)
        && !(value <= 0.0 && code.contains(';') && code.contains('@'))
        && !(value.abs() < 1.0 && code.contains('/') && code.contains('0'))
        && !(value == 0.0 && code.contains('E') && code.contains(['#', '?']))
}

/// Whether the code has something that Blood shows as Excel does and Rust in another way. The same
/// function is in `blood/sheet_model/src/interop_tests.blood`.
fn is_better_in_blood(code: &str) -> bool {
    let has = |code: &str, any: &str| code.contains(|c| any.contains(c));
    let first_of = |code: &str, any: &str| code.find(|c| any.contains(c)).unwrap_or(code.len());
    let plain = code.replace("[$-409]", "").replace("[Red]", "");
    let has_condition = plain.contains("[>1]") || plain.contains("[<=-5]");
    let plain = plain.replace("[>1]", "").replace("[<=-5]", "");
    let timed = plain.len();
    let plain = plain
        .replace("[h]", "")
        .replace("[m]", "")
        .replace("[s]", "");
    let is_elapsed = plain.len() < timed;
    let next_to_exponent = ["E+", "E-"].iter().any(|mark| {
        plain.contains(mark)
            && (has(&plain, ",%")
                || plain
                    .split(mark)
                    .skip(1)
                    .any(|rest| first_of(rest, "0#?") > 0 || has(rest, "#?")))
    });
    has_condition && (!plain.contains(';') || has(&plain, "\"\\_*["))
        || is_elapsed && has(&plain, "hms\\_*")
        || plain.contains("e-")
        || next_to_exponent
        || plain.contains(',')
            && (plain.contains('?') || first_of(&plain, ",") < first_of(&plain, "0#"))
        || plain.find('s').is_some_and(|at| has(&plain[at..], "mM"))
}

#[test]
fn random_number_formats() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut all = Vec::new();
    for _ in 0..100 {
        let mut hash = Hash::new();
        for _ in 0..200 {
            let code: String = (0..=random.below(9))
                .map(|_| PARTS[random.below(PARTS.len())])
                .collect();
            if is_better_in_blood(&code) {
                continue;
            }
            let format = NumberFormat::parse(&code);
            for _ in 0..6 {
                let value = random.number();
                if is_compared(&code, value) {
                    hash.add(&say(
                        &format.format(&Value::Number(value), random.below(8) == 0)
                    ));
                }
            }
            hash.add(&say(&format.format(&Value::text("x"), false)));
        }
        all.push(hash.hex());
    }
    expect(AREA, "random_formats.json", lines(&all));
}

#[test]
fn plain_numbers() {
    let mut random = Random(77);
    let mut all = Vec::new();
    for _ in 0..200 {
        let value = random.number();
        all.push(json!([value, general(value), full_precision(value)]));
    }
    // Numbers right between two with 15 digits.
    for value in [
        1234567890123.125,
        1234567890123.375,
        0.5 + 1e14,
        999999999999999.5,
        1e15 + 5.0,
        1e16 + 50.0,
        100000000000000.5,
    ] {
        all.push(json!([value, general(value), full_precision(value)]));
    }
    for _ in 0..40 {
        let mut hash = Hash::new();
        for _ in 0..2000 {
            let value = random.number();
            hash.add(&general(value));
            hash.add(&full_precision(value));
        }
        all.push(hash.hex());
    }
    expect(AREA, "numbers.json", lines(&all));
}

const TYPED: &[&str] = &[
    "",
    " ",
    "0",
    "7",
    "0.07",
    "-12.5",
    "+3",
    "+-3",
    "-+3",
    "--3",
    ".5",
    "5.",
    ".",
    "-",
    "$1,234.50",
    "-$5",
    "$-5",
    "$$5",
    "- $ 5",
    "(1,000)",
    "(5",
    "5)",
    "()",
    "(-5)",
    "( $5 )",
    "25%",
    "25 %",
    "%25",
    "-25.5%",
    "($25%)",
    "1.5e3",
    "1.5E-3",
    "1e",
    "1e+",
    "1e400",
    "1e-400",
    "1,23",
    "1,234,567",
    "1,2345",
    ",123",
    "1,,234",
    "12,345.6",
    "1.2,3",
    "1,234e5",
    "1.2.3",
    "1-2",
    "12 apples",
    "e5",
    "١٢٣",
    "１２３",
    "inf",
    "NaN",
    "0x10",
    "1_000",
    "123456789012345678901234567890",
    "\u{a0}5\u{a0}",
    "true",
    "TRUE",
    "False",
    "tru",
    "#N/A",
    "#n/a",
    "#REF!",
    "#DIV/0!",
    "#SPILL!",
    "#x",
    "=A1+1",
    "= SUM(A1) ",
    "=",
    "= ",
    "==",
    "'007",
    "'",
    "''",
    " '5",
    "2023-03-15",
    "2023-3-5",
    "2023/3/15",
    "23-3-15",
    "3/15/2023",
    "3/15/23",
    "3/15/29",
    "3/15/30",
    "3/15/123",
    "3-15-2023",
    "15-Mar-2023",
    "15-mar-23",
    "Mar 15, 2023",
    "15 March 2023",
    "March 15 2023",
    "Sept 5, 2024",
    "Sept. 5, 2024",
    "May 5, 2024",
    "may-5-2024",
    "5-may-2024",
    "15/Mar/2023",
    "Mar-2023",
    "2023-02-30",
    "2024-02-29",
    "1900-02-29",
    "1899-12-31",
    "1900-01-01",
    "9999-12-31",
    "0/0/2020",
    "13/13/2023",
    "1/2",
    "555-12-1234",
    "10-20-30-40",
    "May",
    "6:00 PM",
    "6:00pm",
    "12:00 AM",
    "12:30 pm",
    "13:00 pm",
    "0:30 am",
    "25:00",
    "23:59",
    "23:59:59",
    "1:02:03.5",
    "1:2",
    "1:60",
    "1:59:60",
    "123:00",
    "1:2:3:4",
    ":30",
    "1:",
    "2023-03-15 12:00",
    "2023-03-15T12:00:30Z",
    "3/15/2023 6:00 PM",
    "Mar 15, 2023 6:00",
    "15 March 2023 18:30:15",
    "2023-03-15 25:00",
    "2023-03-15  12:00",
    "3/15/23 T5:00",
    "x 5:00",
    "1/1/1 1:00",
    "2024-05-01 TT 5:00",
    "12:00 1/1/2020",
    "1/1/2020 12:00 1:00",
    "\t5",
    "5\n",
    "a\nb",
    "123 456",
    "1 2 3",
    "1 2 2020",
    "Jan 1 1900",
    "31-Apr-2024",
];

fn say_input(input: &Input) -> Json {
    match input {
        Input::Empty => json!("empty"),
        Input::Formula(text) => json!(["formula", text]),
        Input::Text(text) => json!(["text", text]),
        Input::Value(value, format) => match value {
            Value::Number(v) => json!(["number", v, format]),
            Value::Bool(v) => json!(["bool", v, format]),
            Value::Error(e) => json!(["error", e.as_str(), format]),
            _ => json!("?"),
        },
    }
}

/// Whether it can be a duration or a date with spaces and a time, which are only text in Rust. See
/// `blood/sheet_model`.
fn can_be_text(raw: &str) -> bool {
    let Some((before, _)) = raw.split_once(':') else {
        return false;
    };
    let hours = &before[before.trim_end_matches(|c: char| c.is_ascii_digit()).len()..];
    hours.len() > 2
        || hours.parse::<u32>().is_ok_and(|hours| hours > 23)
        || before.contains("Jan")
        || before.contains("may")
}

#[test]
fn typed_texts() {
    let mut all = Vec::new();
    for raw in TYPED {
        all.push(json!({
            "raw": raw,
            "plain": say_input(&parse_input(raw, false)),
            "mac": say_input(&parse_input(raw, true)),
            "percent": say_input(&parse_typed(raw, "0.0%", false)),
            "text": say_input(&parse_typed(raw, "@", false)),
        }));
    }
    expect(AREA, "typed.json", lines(&all));
    // Dates of all years, and texts made of parts of dates and numbers.
    let mut random = Random(4711);
    const BITS: &[&str] = &[
        "1", "2", "12", "30", "2024", "1999", "99", "/", "-", ":", " ", ",", ".", "$", "%", "(",
        ")", "e", "Jan", "may", "AM", "pm", "T", "Z", "+", "000", "é",
    ];
    let mut hashes = Vec::new();
    for _ in 0..50 {
        let mut hash = Hash::new();
        for _ in 0..1000 {
            let raw: String = (0..=random.below(8))
                .map(|_| BITS[random.below(BITS.len())])
                .collect();
            if !can_be_text(&raw) {
                hash.add(&say_input(&parse_input(&raw, false)).to_string());
            }
        }
        hashes.push(hash.hex());
    }
    expect(AREA, "random_typed.json", lines(&hashes));
}

#[test]
fn dates() {
    let mut random = Random(99);
    let mut hashes = Vec::new();
    for _ in 0..20 {
        let mut hash = Hash::new();
        for _ in 0..1000 {
            let serial = (random.below(2_960_000 * 100_000) as f64 - 1000.0) / 100_000.0;
            let mac = random.below(2) == 0;
            let decimals = random.below(10);
            match date_parts(serial, mac, decimals) {
                None => hash.add("none"),
                Some(d) => {
                    hash.add(&format!(
                        "{} {} {} {} {} {} {} {}",
                        d.year, d.month, d.day, d.weekday, d.hour, d.minute, d.second, d.nanos
                    ));
                    hash.add(&format!(
                        "{}",
                        serial_from_date(d.year, d.month, d.day.max(1), mac)
                    ));
                }
            }
            hash.add(&date_input(serial, mac).unwrap_or_default());
        }
        hashes.push(hash.hex());
    }
    expect(AREA, "dates.json", lines(&hashes));
}

#[test]
fn error_names() {
    let all: Vec<Json> = [
        "#NULL!",
        "#div/0!",
        "#VALUE!",
        "#Ref!",
        "#NAME?",
        "#NUM!",
        "#N/A",
        "#SPILL!",
        "#CALC!",
        "#GETTING_DATA",
        "#N/A ",
        "N/A",
        "#",
    ]
    .iter()
    .map(|t| json!([t, ErrorKind::parse(t).map(ErrorKind::as_str)]))
    .collect();
    expect(AREA, "errors.json", lines(&all));
}
