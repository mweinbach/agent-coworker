//! Expected values come from Excel's documentation and from working the formulas out by hand.
//! LibreOffice agrees with them, apart from functions it does not have and the places where it
//! works differently from Excel.

use super::*;
use crate::sheets::model::{Area, DefinedName, ErrorKind, FileKind, Sheet, Table, Value, Workbook};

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

fn book(sheets: &[(&str, &[(&str, &str)])]) -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    for (name, cells) in sheets {
        let mut sheet = Sheet {
            name: (*name).into(),
            ..Sheet::default()
        };
        for (address, text) in *cells {
            put(&mut sheet, address, text);
        }
        book.sheets.push(sheet);
    }
    book
}

fn sales() -> Workbook {
    let mut book = book(&[
        (
            "Data",
            &[
                ("A1", "Region"),
                ("B1", "Units"),
                ("C1", "Price"),
                ("D1", "Date"),
                ("A2", "North"),
                ("B2", "10"),
                ("C2", "2.5"),
                ("D2", "45292"),
                ("A3", "South"),
                ("B3", "20"),
                ("C3", "1.5"),
                ("D3", "45323"),
                ("A4", "East"),
                ("B4", "30"),
                ("C4", "4"),
                ("D4", "45352"),
                ("A5", "north"),
                ("B5", "40"),
                ("C5", "3"),
                ("D5", "45383"),
                ("A6", "West"),
                ("B6", "text"),
                ("D6", "45413"),
                ("F1", "1"),
                ("F2", "3"),
                ("F3", "5"),
                ("F4", "7"),
                ("G1", "one"),
                ("G2", "three"),
                ("G3", "five"),
                ("G4", "seven"),
                ("H1", "#DIV/0!"),
                ("H2", "TRUE"),
                ("H3", "12"),
            ],
        ),
        ("My Sheet", &[("A1", "100"), ("B2", "=A1*2")]),
        ("Third", &[("A1", "7")]),
    ]);
    book.sheets[0].tables.push(Table {
        name: "Sales".into(),
        area: Area::parse("A1:D6").unwrap(),
        columns: ["Region", "Units", "Price", "Date"]
            .map(String::from)
            .into(),
        header_rows: 1,
        ..Table::default()
    });
    book.names.push(DefinedName {
        name: "Rate".into(),
        sheet: None,
        formula: "0.25".into(),
        hidden: false,
        comment: String::new(),
    });
    book.names.push(DefinedName {
        name: "Units".into(),
        sheet: None,
        formula: "Data!$B$2:$B$5".into(),
        hidden: false,
        comment: String::new(),
    });
    book
}

fn show(value: &Value) -> String {
    match value {
        Value::Empty => "empty".into(),
        Value::Number(v) => {
            let text = format!("{v:.9}");
            text.trim_end_matches('0').trim_end_matches('.').into()
        }
        Value::Text(text) => format!("\"{text}\""),
        Value::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        Value::Error(e) => e.as_str().into(),
    }
}

/// Puts each formula in its own cell of column K and compares the results.
fn check(cases: &[(&str, &str)]) {
    let mut book = sales();
    for (i, (formula, _)) in cases.iter().enumerate() {
        let need = array_need(&book, (0, i as u32 * 20, 10), formula);
        let cell = book.sheets[0].cell_mut(i as u32 * 20, 10);
        cell.formula = Some((*formula).into());
        if need != ArrayNeed::No {
            cell.extra_mut().array = Some(Area::cell(i as u32 * 20, 10));
            cell.extra_mut().spills = true;
        }
    }
    let outcome = recalculate(&mut book, Scope::All);
    let mut wrong = Vec::new();
    for (i, (formula, expected)) in cases.iter().enumerate() {
        let row = i as u32 * 20;
        let cell = book.sheets[0].cell(row, 10).unwrap();
        let area = cell.array().unwrap_or(Area::cell(row, 10));
        let lines: Vec<String> = (area.top..=area.bottom)
            .map(|r| {
                let values = (area.left..=area.right).map(|c| {
                    book.sheets[0]
                        .cell(r, c)
                        .map_or("empty".into(), |c| show(&c.value))
                });
                values.collect::<Vec<_>>().join(",")
            })
            .collect();
        let mut actual = lines.join(";");
        if let Some(kept) = outcome
            .kept
            .iter()
            .find(|k| (k.sheet, k.row, k.col) == (0, row, 10))
        {
            actual = format!("kept: {}", kept.reason);
        }
        if actual != *expected {
            wrong.push(format!(
                "={formula}\n  expected {expected}\n  got      {actual}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn arithmetic_and_comparisons() {
    check(&[
        ("1+2*3^2", "19"),
        ("-2^2", "4"),
        ("2^3^2", "64"),
        ("50%*10", "5"),
        ("1/0", "#DIV/0!"),
        ("0.1+0.2-0.3", "0"),
        ("1.1-1", "0.1"),
        ("\"3\"*\"4\"", "12"),
        ("\"a\"+1", "#VALUE!"),
        ("\"a\"&1&TRUE", "\"a1TRUE\""),
        ("0.1+0.2=0.3", "TRUE"),
        ("\"ABC\"=\"abc\"", "TRUE"),
        ("\"a\">1", "TRUE"),
        ("TRUE>\"z\"", "TRUE"),
        ("Z99=0", "TRUE"),
        ("Z99=\"\"", "TRUE"),
        ("Z99", "0"),
        ("B2:B3 B3:B4", "20"),
        ("'My Sheet'!B2", "200"),
        ("Missing!A1", "#REF!"),
        ("NoSuchName", "#NAME?"),
        ("Rate*4", "1"),
        ("SUM(Units)", "100"),
        ("SUM(Data:Third!A1)", "107"),
        (
            "NOSUCH(1)",
            "kept: It uses the function NOSUCH, which cannot be calculated here.",
        ),
        (
            "[1]Data!A1",
            "kept: It uses a reference to another file, which cannot be calculated here.",
        ),
    ]);
}

#[test]
fn math() {
    check(&[
        ("SUM(B2:B6,5,\"6\",TRUE)", "112"),
        ("SUM(H1:H3)", "#DIV/0!"),
        ("SUM(H2:H3)", "12"),
        ("PRODUCT(B2:B4)", "6000"),
        ("SUMPRODUCT(B2:B5,C2:C5)", "295"),
        ("SUMPRODUCT((A2:A5=\"north\")*B2:B5)", "50"),
        ("SUMPRODUCT(--(B2:B5>15),C2:C5)", "8.5"),
        ("SUMSQ(3,4)", "25"),
        ("ROUND(2.5,0)", "3"),
        ("ROUND(-2.5,0)", "-3"),
        ("ROUND(1.005,2)", "1.01"),
        ("ROUND(1234.5,-2)", "1200"),
        ("ROUND(1.234E-18,20)=1.23E-18", "TRUE"),
        ("ROUNDUP(1.234E-18,20)=1.24E-18", "TRUE"),
        ("ROUND(1234.5678,300)", "1234.5678"),
        ("ROUND(1234.5,-300)", "0"),
        ("ROUNDUP(3.2,0)", "4"),
        ("ROUNDUP(-3.21,1)", "-3.3"),
        ("ROUNDDOWN(-3.9,0)", "-3"),
        ("TRUNC(8.99,1)", "8.9"),
        ("INT(-8.9)", "-9"),
        ("MOD(-3,2)", "1"),
        ("MOD(3,-2)", "-1"),
        ("MOD(5.3,0.1)", "0"),
        ("QUOTIENT(-10,3)", "-3"),
        ("MROUND(10,3)", "9"),
        ("MROUND(1.3,0.2)", "1.4"),
        ("CEILING(2.5,1)", "3"),
        ("CEILING(-2.5,-2)", "-4"),
        ("CEILING(1.1,0.1)", "1.1"),
        ("FLOOR(-2.5,2)", "-4"),
        ("CEILING.MATH(-5.5,2)", "-4"),
        ("CEILING.MATH(-5.5,2,-1)", "-6"),
        ("FLOOR.MATH(-8.1,2)", "-10"),
        ("EVEN(1.5)", "2"),
        ("ODD(-2)", "-3"),
        ("ODD(1.5)", "3"),
        ("LOG(8,2)", "3"),
        ("LN(EXP(2))", "2"),
        ("SQRT(-1)", "#NUM!"),
        ("POWER(2,10)", "1024"),
        ("0^0", "#NUM!"),
        ("ATAN2(1,1)", "0.785398163"),
        ("DEGREES(PI())", "180"),
        ("FACT(5)", "120"),
        ("COMBIN(8,2)", "28"),
        ("PERMUT(5,2)", "20"),
        ("GCD(24,36)", "12"),
        ("LCM(4,6)", "12"),
        ("BASE(15,2,8)", "\"00001111\""),
        ("DECIMAL(\"FF\",16)", "255"),
        ("DEC2HEX(-1)", "\"FFFFFFFFFF\""),
        ("HEX2DEC(\"FFFFFFFFFF\")", "-1"),
        ("BIN2DEC(\"1100100\")", "100"),
        ("BITAND(13,25)", "9"),
        ("ROMAN(1994)", "\"MCMXCIV\""),
        ("ARABIC(\"mcmxciv\")", "1994"),
        ("SUBTOTAL(9,B2:B6)", "100"),
        ("SUBTOTAL(103,A2:A6)", "5"),
        ("AGGREGATE(9,6,H1:H3)", "12"),
        ("AGGREGATE(14,6,B2:B5/(B2:B5<35),1)", "30"),
        ("MDETERM({1,2;3,4})", "-2"),
        ("MMULT({1,2;3,4},{1;1})", "3;7"),
        ("MINVERSE({2,0;0,4})", "0.5,0;0,0.25"),
        ("MUNIT(2)", "1,0;0,1"),
    ]);
}

#[test]
fn functions_about_cells_answer_for_each_cell() {
    check(&[
        ("ROW(A1:A3)", "1;2;3"),
        ("COLUMN(B1:D1)", "2,3,4"),
        ("ROW(B2:D2)", "2"),
        ("SUM(ROW(A1:A3))", "6"),
        ("SUM(ROW(INDIRECT(\"1:4\")))", "10"),
        ("ROW(A1:A3)*2", "2;4;6"),
        ("ROW(C7)", "7"),
        ("ROW()", "141"),
        ("ISFORMULA(A1:B1)", "FALSE,FALSE"),
        ("ISFORMULA(K1)", "TRUE"),
        ("FORMULATEXT(K41)", "\"=ROW(B2:D2)\""),
        ("FORMULATEXT(A1)", "#N/A"),
        ("SUM(--ISFORMULA(K1:K41))", "3"),
    ]);
}

#[test]
fn a_result_past_the_end_of_the_results_is_not_available() {
    check(&[
        ("LOOKUP(1,{1;2},{10})", "10"),
        ("LOOKUP(2,{1;2},{10})", "#N/A"),
        ("LOOKUP(2,{1;2},B2:B2)", "#N/A"),
    ]);
}

#[test]
fn only_real_totals_are_left_out_of_a_total() {
    let mut book = sales();
    let formulas = [
        "LEN(\"SUBTOTAL(\")",
        "SUBTOTAL(9,B2:B6)",
        "1+subtotal(9,B2:B6)",
        "AGGREGATE(9,6,B2:B6)",
        "LEN(\"AGGREGATE(\")",
    ];
    for (row, formula) in formulas.iter().enumerate() {
        book.sheets[0].cell_mut(row as u32, 20).formula = Some((*formula).into());
    }
    book.sheets[0].cell_mut(5, 20).formula = Some("SUBTOTAL(9,U1:U5)".into());
    recalculate(&mut book, Scope::All);
    let total = &book.sheets[0].cell(5, 20).unwrap().value;
    // Only the two lengths count, 9 and 10.
    assert_eq!(show(total), "19");
}

#[test]
fn statistics() {
    check(&[
        ("COUNT(A1:C6)", "8"),
        ("COUNTA(A1:C6)", "17"),
        ("COUNTBLANK(A1:C6)", "1"),
        ("AVERAGE(B2:B6)", "25"),
        ("AVERAGE(A2:A6)", "#DIV/0!"),
        ("AVERAGEA(B2:B6)", "20"),
        ("MAX(B2:B6)", "40"),
        ("MIN(B2:B6,3)", "3"),
        ("COUNTIF(A2:A6,\"north\")", "2"),
        ("COUNTIF(A2:A6,\"*th\")", "3"),
        ("COUNTIF(B2:B6,\">=20\")", "3"),
        ("COUNTIF(B2:B6,\"<>20\")", "4"),
        ("COUNTIF(A:A,\"\")", "1048570"),
        ("SUMIF(A2:A6,\"north\",B2:B6)", "50"),
        ("SUMIF(B2:B5,\">15\")", "90"),
        ("SUMIF(Third!B5:B6,\"\",B2:B3)", "30"),
        ("SUMIFS(B2:B3,Third!B5:B6,\"\")", "30"),
        ("MAXIFS(B2:B3,Third!B5:B6,\"\")", "20"),
        ("SUMIFS(B2:B5,A2:A5,\"north\",C2:C5,\">2.6\")", "40"),
        ("SUMIFS(B:B,A:A,\"north\")", "50"),
        ("COUNTIFS(A2:A5,\"n*\",B2:B5,\"<15\")", "1"),
        ("AVERAGEIF(A2:A6,\"north\",B2:B6)", "25"),
        ("AVERAGEIFS(B2:B5,A2:A5,\"none\")", "#DIV/0!"),
        ("MAXIFS(B2:B5,A2:A5,\"north\")", "40"),
        ("MINIFS(B2:B5,A2:A5,\"north\")", "10"),
        ("COUNTIF(A2:A6,{\"north\",\"South\"})", "2,1"),
        ("MEDIAN(B2:B5)", "25"),
        ("MODE(1,2,2,3)", "2"),
        ("STDEV(B2:B5)", "12.909944487"),
        ("STDEV.P(B2:B5)", "11.180339887"),
        ("VAR(B2:B5)", "166.666666667"),
        ("LARGE(B2:B5,2)", "30"),
        ("SMALL(B2:B5,{1,2})", "10,20"),
        ("LARGE(B2:B5,9)", "#NUM!"),
        ("PERCENTILE(B2:B5,0.3)", "19"),
        ("PERCENTILE.EXC(B2:B5,0.3)", "15"),
        ("QUARTILE(B2:B5,1)", "17.5"),
        ("RANK(20,B2:B5)", "3"),
        ("RANK(20,B2:B5,1)", "2"),
        ("RANK.AVG(2,{1,2,2,3})", "2.5"),
        ("PERCENTRANK(B2:B5,25)", "0.5"),
        ("CORREL(F1:F4,B2:B5)", "1"),
        ("SLOPE(B2:B5,F1:F4)", "5"),
        ("INTERCEPT(B2:B5,F1:F4)", "5"),
        ("FORECAST(9,B2:B5,F1:F4)", "50"),
        ("RSQ(B2:B5,C2:C5)", "0.246153846"),
        ("COVAR(F1:F4,B2:B5)", "25"),
        ("GEOMEAN(4,9)", "6"),
        ("SKEW(1,2,2,9)", "1.900103815"),
        ("NORM.S.DIST(1.96,TRUE)", "0.975002105"),
        ("NORM.S.INV(0.975)", "1.959963985"),
        ("NORM.INV(0.9,100,15)", "119.223273483"),
        ("NORM.DIST(-9,0,1,TRUE)*1E19", "1.128588406"),
        ("BINOM.DIST(3,10,0.5,TRUE)", "0.171875"),
        ("POISSON.DIST(2,3,FALSE)", "0.224041808"),
        ("FREQUENCY(B2:B5,{15,30})", "1;2;1"),
        ("TRIMMEAN({1,2,3,100},0.5)", "2.5"),
    ]);
}

#[test]
fn logic() {
    check(&[
        ("IF(1>2,\"a\",\"b\")", "\"b\""),
        ("IF(1>2,\"a\")", "FALSE"),
        ("IF(TRUE,,5)", "0"),
        ("IF(TRUE,1,1/0)", "1"),
        ("IF(H1,1,2)", "#DIV/0!"),
        ("IFERROR(1/0,\"none\")", "\"none\""),
        ("IFERROR(5,\"none\")", "5"),
        ("IFNA(1/0,3)", "#DIV/0!"),
        ("IFNA(NA(),3)", "3"),
        ("IFS(B2>50,\"big\",B2>5,\"small\")", "\"small\""),
        ("IFS(FALSE,1)", "#N/A"),
        ("SWITCH(2,1,\"one\",2,\"two\",\"other\")", "\"two\""),
        ("SWITCH(9,1,\"one\",\"other\")", "\"other\""),
        ("CHOOSE(2,\"a\",\"b\",1/0)", "\"b\""),
        ("AND(TRUE,1,B2>5)", "TRUE"),
        ("OR(FALSE,0)", "FALSE"),
        ("XOR(TRUE,TRUE,TRUE)", "TRUE"),
        ("NOT(0)", "TRUE"),
        ("ISBLANK(Z1)", "TRUE"),
        ("ISNUMBER(B6)", "FALSE"),
        ("ISERROR(H1)", "TRUE"),
        ("ISNA(H1)", "FALSE"),
        ("ERROR.TYPE(H1)", "2"),
        ("SUM(IF(B2:B5>15,B2:B5))", "90"),
        ("IF({TRUE,FALSE},1,2)", "1,2"),
        ("LET(x,5,y,x*2,x+y)", "15"),
        ("LAMBDA(a,b,a*b)(3,4)", "12"),
        ("MAP(F1:F3,LAMBDA(v,v*v))", "1;9;25"),
        ("REDUCE(0,F1:F4,LAMBDA(a,v,a+v))", "16"),
        ("SCAN(0,F1:F3,LAMBDA(a,v,a+v))", "1;4;9"),
        ("BYROW(B2:C3,LAMBDA(r,SUM(r)))", "12.5;21.5"),
        ("LET(f,LAMBDA(g,n,IF(n<2,1,n*g(g,n-1))),f(f,5))", "120"),
        ("LET(f,LAMBDA(g,g(g)),f(f))", "#NUM!"),
    ]);
}

#[test]
fn lookups() {
    check(&[
        ("VLOOKUP(\"south\",A2:C5,3,FALSE)", "1.5"),
        ("VLOOKUP(\"nowhere\",A2:C5,3,FALSE)", "#N/A"),
        ("VLOOKUP(\"south\",A2:C5,9,FALSE)", "#REF!"),
        ("VLOOKUP(4,F1:G4,2)", "\"three\""),
        ("VLOOKUP(0,F1:G4,2)", "#N/A"),
        ("VLOOKUP(\"s*\",A2:B5,2,0)", "20"),
        ("HLOOKUP(\"price\",A1:C3,3,FALSE)", "1.5"),
        ("MATCH(5,F1:F4,0)", "3"),
        ("MATCH(6,F1:F4)", "3"),
        ("MATCH(6,{9,7,5},-1)", "2"),
        ("INDEX(A2:C5,2,3)", "1.5"),
        ("INDEX(F1:F4,9)", "#REF!"),
        ("SUM(INDEX(B2:C5,0,1))", "100"),
        (
            "INDEX(A2:A5,MATCH(1,INDEX((A2:A5=\"north\")*(B2:B5>15),0),0))",
            "\"north\"",
        ),
        ("LOOKUP(6,F1:F4,G1:G4)", "\"five\""),
        ("LOOKUP(2,1/(A2:A5=\"north\"),B2:B5)", "40"),
        ("XLOOKUP(\"East\",A2:A5,B2:B5)", "30"),
        ("XLOOKUP(\"none\",A2:A5,B2:B5,\"missing\")", "\"missing\""),
        ("XLOOKUP(2,{1,2,3},{4,5,6})", "5"),
        ("XLOOKUP(4,F1:F4,G1:G4,,-1)", "\"three\""),
        ("XLOOKUP(4,F1:F4,G1:G4,,1)", "\"five\""),
        ("XLOOKUP(\"north\",A2:A5,B2:B5,,0,-1)", "40"),
        ("XLOOKUP(\"south\",A2:A5,B2:C5)", "20,1.5"),
        ("XMATCH(\"e*\",A2:A5,2)", "3"),
        ("SUM(OFFSET(B2,1,0,2,1))", "50"),
        ("SUM(INDIRECT(\"B2:B\"&4))", "60"),
        ("INDIRECT(\"'My Sheet'!A1\")", "100"),
        ("INDIRECT(\"nonsense!!\")", "#REF!"),
        ("ROW(C7)", "7"),
        ("COLUMN(C7)", "3"),
        ("ROWS(A1:B9)", "9"),
        ("COLUMNS(A1:B9)", "2"),
        ("ADDRESS(2,3)", "\"$C$2\""),
        ("ADDRESS(2,3,4,TRUE,\"My Sheet\")", "\"'My Sheet'!C2\""),
        ("SUM(Sales[Units])", "100"),
        ("COUNTA(Sales[[#Headers],[Region]:[Price]])", "3"),
        ("Sales[@Units]", "#VALUE!"),
        ("TRANSPOSE(F1:F3)", "1,3,5"),
        ("HYPERLINK(\"https://example.com\",\"here\")", "\"here\""),
        ("SHEETS()", "3"),
    ]);
}

#[test]
fn arrays() {
    check(&[
        (
            "FILTER(A2:B5,B2:B5>15)",
            "\"South\",20;\"East\",30;\"north\",40",
        ),
        ("FILTER(A2:A5,B2:B5>99,\"none\")", "\"none\""),
        ("FILTER(A2:A5,B2:B5>99)", "#CALC!"),
        (
            "SORT(A2:A6)",
            "\"East\";\"North\";\"north\";\"South\";\"West\"",
        ),
        ("SORT(B2:C4,2,-1)", "30,4;10,2.5;20,1.5"),
        ("SORTBY({1,2,3;4,5,6},{1;2},1,{1,2,3},1)", "#VALUE!"),
        ("SORTBY({1,2,3;4,5,6},{3,1,2},1)", "2,3,1;5,6,4"),
        ("SORTBY(A2:A4,B2:B4,-1)", "\"East\";\"South\";\"North\""),
        ("UNIQUE(A2:A6)", "\"North\";\"South\";\"East\";\"West\""),
        ("UNIQUE({#N/A;#DIV/0!;#N/A})", "#N/A;#DIV/0!"),
        ("UNIQUE({#N/A;#DIV/0!;#N/A},,TRUE)", "#DIV/0!"),
        ("UNIQUE(A2:A6,,TRUE)", "\"South\";\"East\";\"West\""),
        ("SEQUENCE(2,3,10,5)", "10,15,20;25,30,35"),
        ("TAKE(A2:B5,-1)", "\"north\",40"),
        ("DROP(B2:B5,2)", "30;40"),
        ("CHOOSECOLS(A2:C3,3,1)", "2.5,\"North\";1.5,\"South\""),
        ("VSTACK(F1:F2,{9,8})", "1,#N/A;3,#N/A;9,8"),
        ("HSTACK(F1:F2,G1:G2)", "1,\"one\";3,\"three\""),
        ("TOCOL({1,2;3,4})", "1;2;3;4"),
        ("WRAPROWS({1,2,3},2,0)", "1,2;3,0"),
        ("B2:B4*2", "20;40;60"),
        ("F1:F2+{10,20}", "11,21;13,23"),
        ("MAX(LEN(G1:G4))", "5"),
    ]);
}

#[test]
fn text() {
    check(&[
        ("LEFT(\"Quarter\",3)", "\"Qua\""),
        ("RIGHT(\"Quarter\",3)", "\"ter\""),
        ("MID(\"Quarter\",2,3)", "\"uar\""),
        ("LEN(\"héllo😀\")", "7"),
        ("UPPER(\"straße\")", "\"STRAßE\""),
        ("PROPER(\"hELLO wORLD-wide\")", "\"Hello World-Wide\""),
        ("TRIM(\"  a   b \")", "\"a b\""),
        ("SUBSTITUTE(\"a-b-c\",\"-\",\"+\",2)", "\"a-b+c\""),
        ("REPLACE(\"abcdef\",2,3,\"X\")", "\"aXef\""),
        ("FIND(\"b\",\"abcb\",3)", "4"),
        ("FIND(\"B\",\"abc\")", "#VALUE!"),
        ("SEARCH(\"B?\",\"abc\")", "2"),
        ("TEXT(1234.5,\"#,##0.00\")", "\"1,234.50\""),
        ("TEXT(45292,\"yyyy-mm-dd\")", "\"2024-01-01\""),
        ("TEXT(0.256,\"0.0%\")", "\"25.6%\""),
        ("VALUE(\"$1,234.50\")", "1234.5"),
        ("VALUE(\"12%\")", "0.12"),
        ("VALUE(\"abc\")", "#VALUE!"),
        ("NUMBERVALUE(\"1.234,5\",\",\",\".\")", "1234.5"),
        (
            "TEXTJOIN(\", \",TRUE,A2:A4,Z1,\"end\")",
            "\"North, South, East, end\"",
        ),
        ("CONCAT(A2:A3,1)", "\"NorthSouth1\""),
        ("CONCATENATE(\"a\",B2)", "\"a10\""),
        ("REPT(\"ab\",3)", "\"ababab\""),
        ("EXACT(\"a\",\"A\")", "FALSE"),
        ("CHAR(65)", "\"A\""),
        ("CODE(\"€\")", "128"),
        ("UNICHAR(8364)", "\"€\""),
        ("FIXED(1234.567,1)", "\"1,234.6\""),
        ("DOLLAR(-1234.567)", "\"($1,234.57)\""),
        ("TEXTBEFORE(\"a/b/c\",\"/\",2)", "\"a/b\""),
        ("TEXTAFTER(\"a/b/c\",\"/\",-1)", "\"c\""),
        ("TEXTSPLIT(\"a,b;c\",\",\",\";\")", "\"a\",\"b\";\"c\",#N/A"),
        ("T(5)&N(\"x\")", "\"0\""),
        ("1/3&\"\"", "\"0.333333333333333\""),
    ]);
}

#[test]
fn dates() {
    check(&[
        ("DATE(2024,2,29)", "45351"),
        ("DATE(2024,14,1)", "45689"),
        ("DATE(2024,3,0)", "45351"),
        ("DATE(1900,3,1)", "61"),
        ("YEAR(45351)", "2024"),
        ("MONTH(45351)", "2"),
        ("DAY(45351)", "29"),
        ("TIME(12,30,0)", "0.520833333"),
        ("HOUR(0.75)", "18"),
        ("MINUTE(\"10:45\")", "45"),
        ("WEEKDAY(45292)", "2"),
        ("WEEKDAY(45292,2)", "1"),
        ("WEEKNUM(45299)", "2"),
        ("ISOWEEKNUM(DATE(2021,1,3))", "53"),
        ("EDATE(DATE(2024,1,31),1)", "45351"),
        ("EOMONTH(DATE(2024,1,15),0)", "45322"),
        ("DAYS(45300,45292)", "8"),
        ("DAYS360(DATE(2024,1,30),DATE(2024,3,31))", "60"),
        ("YEARFRAC(DATE(2024,1,1),DATE(2024,7,1))", "0.5"),
        ("YEARFRAC(DATE(2023,1,1),DATE(2024,1,1),1)", "1"),
        ("DATEDIF(DATE(2020,2,15),DATE(2024,1,10),\"Y\")", "3"),
        ("DATEDIF(DATE(2020,2,15),DATE(2024,1,10),\"YM\")", "10"),
        ("DATEDIF(DATE(2020,2,15),DATE(2024,1,10),\"D\")", "1425"),
        ("NETWORKDAYS(DATE(2024,1,1),DATE(2024,1,31))", "23"),
        (
            "NETWORKDAYS(DATE(2024,1,1),DATE(2024,1,31),DATE(2024,1,1))",
            "22",
        ),
        ("WORKDAY(DATE(2024,1,1),10)", "45306"),
        ("WORKDAY(DATE(2024,1,8),-1)", "45296"),
        ("NETWORKDAYS.INTL(DATE(2024,1,1),DATE(2024,1,7),7)", "5"),
        ("DATEVALUE(\"2024-01-01\")", "45292"),
        ("TEXT(D2,\"mmm yyyy\")", "\"Jan 2024\""),
        ("TODAY()=INT(NOW())", "TRUE"),
    ]);
}

#[test]
fn finance() {
    check(&[
        ("PMT(0.08/12,10,10000)", "-1037.032089359"),
        ("PMT(0,10,1000)", "-100"),
        ("PMT(0.06/12,216,0,50000)", "-129.081160868"),
        ("IPMT(0.1/12,1,36,8000)", "-66.666666667"),
        ("PPMT(0.1/12,1,24,2000)", "-75.623186008"),
        ("PV(0.08/12,240,500)", "-59777.145851188"),
        ("FV(0.06/12,10,-200,-500,1)", "2581.40337406"),
        ("NPER(0.01,-100,-1000,10000,1)", "59.673865674"),
        ("RATE(48,-200,8000)*12", "0.09241767"),
        ("RATE(10,0,-100,200)", "0.071773463"),
        ("RATE(10,-200,-500,FV(0.06/12,10,-200,-500,1),1)*12", "0.06"),
        ("NPV(0.1,-10000,3000,4200,6800)", "1188.443412335"),
        ("IRR({-70000,12000,15000,18000,21000,26000})", "0.086630948"),
        (
            "XNPV(0.09,{-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904})",
            "2086.647602032",
        ),
        (
            "XIRR({-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904})",
            "0.373362534",
        ),
        (
            "MIRR({-120000,39000,30000,21000,37000,46000},0.1,0.12)",
            "0.12609413",
        ),
        ("SLN(30000,7500,10)", "2250"),
        ("SYD(30000,7500,10,1)", "4090.909090909"),
        ("DDB(2400,300,10,1)", "480"),
        ("DB(1000000,100000,6,1,7)", "186083.333333333"),
        ("EFFECT(0.0525,4)", "0.053542667"),
        ("CUMIPMT(0.09/12,360,125000,13,24,0)", "-11135.232130751"),
    ]);
}

#[test]
fn plain_formulas_use_the_cell_in_line() {
    let mut book = book(&[(
        "S",
        &[
            ("A1", "1"),
            ("A2", "2"),
            ("B2", "=A1:A3*10"),
            ("B9", "=A1:A3*10"),
        ],
    )]);
    recalculate(&mut book, Scope::All);
    let value = |row| book.sheets[0].cell(row, 1).unwrap().value.clone();
    assert_eq!(value(1), Value::Number(20.0));
    assert_eq!(value(8), Value::Error(ErrorKind::Value));
}

#[test]
fn only_formulas_that_depend_on_a_change_are_calculated() {
    let mut book = book(&[(
        "S",
        &[
            ("A1", "1"),
            ("B1", "=A1+1"),
            ("C1", "=SUM(A:B)"),
            ("D1", "=Z1"),
            ("E1", "=NOSUCH(Z1)"),
            ("F1", "=NOSUCH(A1)"),
        ],
    )]);
    let sheet = &mut book.sheets[0];
    for col in 1..6 {
        sheet.cell_mut(0, col).value = Value::Number(99.0);
    }
    sheet.cell_mut(0, 0).value = Value::Number(5.0);
    let outcome = recalculate(&mut book, Scope::Changed(&[(0, Area::cell(0, 0))]));
    let row = book.sheets[0].rows.get(0).unwrap();
    let values: Vec<String> = row.cells.iter().map(|c| show(&c.1.value)).collect();
    assert_eq!(values, ["5", "6", "11", "99", "99", "99"]);
    assert_eq!(outcome.changed, [(0, 0, 1), (0, 0, 2)]);
    assert_eq!(outcome.kept.len(), 1);
    assert_eq!(outcome.kept[0].col, 5);
}

#[test]
fn circles_and_what_uses_them_keep_their_values() {
    let mut book = book(&[(
        "S",
        &[
            ("A1", "=B1"),
            ("B1", "=A1+1"),
            ("C1", "=B1*2"),
            ("D1", "=IF(TRUE,1,E1)"),
            ("E1", "=D1+1"),
        ],
    )]);
    let outcome = recalculate(&mut book, Scope::All);
    let kept: Vec<_> = outcome
        .kept
        .iter()
        .map(|k| (k.col, k.reason.as_str()))
        .collect();
    assert_eq!(
        kept,
        [
            (0, "It is part of a circular reference."),
            (1, "It is part of a circular reference."),
            (2, "It uses B1, which kept its old value."),
        ]
    );
    assert_eq!(show(&book.sheets[0].cell(0, 4).unwrap().value), "2");
}

#[test]
fn long_chains_and_running_totals_finish_quickly() {
    let mut book = book(&[("S", &[])]);
    let sheet = &mut book.sheets[0];
    let count = 20_000u32;
    for row in 0..count {
        sheet.cell_mut(row, 0).value = Value::Number(1.0);
        sheet.cell_mut(row, 1).formula = Some(if row == count - 1 {
            "A1".into()
        } else {
            format!("B{}+1", row + 2).into()
        });
        sheet.cell_mut(row, 2).formula = Some(format!("VLOOKUP({row}+1,B:B,1,FALSE)").into());
    }
    let start = std::time::Instant::now();
    let outcome = recalculate(&mut book, Scope::All);
    assert_eq!(outcome.kept, []);
    assert_eq!(
        show(&book.sheets[0].cell(0, 1).unwrap().value),
        count.to_string()
    );
    assert_eq!(show(&book.sheets[0].cell(9, 2).unwrap().value), "10");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn work_is_bounded() {
    let mut book = book(&[(
        "S",
        &[("A1", "=SUM(SEQUENCE(1000,1000)*SEQUENCE(1000,1000))")],
    )]);
    let nested = "MMULT(SEQUENCE(1000,1000),SEQUENCE(1000,1000))";
    for col in 1..4 {
        book.sheets[0].cell_mut(0, col).formula = Some(format!("SUM({nested})").into());
    }
    let outcome = recalculate(&mut book, Scope::All);
    assert_eq!(outcome.kept.len(), 3, "{:?}", outcome.kept);
    assert_eq!(outcome.kept[0].reason, "It takes too long to calculate.");
}

#[test]
fn work_that_reads_no_cells_is_bounded() {
    for formula in [
        "=LET(f,LAMBDA(g,n,IF(n=0,0,g(g,n-1)+g(g,n-1))),f(f,40))",
        "=SUM(LEN(SEQUENCE(100000)&REPT(\"x\",32000)))",
        "=LET(t,REPT(\"x\",32000),SUM(MAP(SEQUENCE(1000000),LAMBDA(i,LEN(t)))))",
        "=LET(a,SEQUENCE(1000000),SUM(MAP(a,LAMBDA(i,SUM(a)))))",
        "=LET(a,SEQUENCE(1000000),SUM(XMATCH(-a,a)))",
        "=REDUCE(0,SEQUENCE(1000000),LAMBDA(a,b,ROWS(SEQUENCE(1000000))))",
        "=SUM(LARGE(SEQUENCE(100000),SEQUENCE(100000)))",
    ] {
        let mut book = book(&[("S", &[("A1", formula)])]);
        let start = std::time::Instant::now();
        let outcome = recalculate(&mut book, Scope::All);
        assert_eq!(outcome.kept.len(), 1, "{formula}");
        assert_eq!(outcome.kept[0].reason, "It takes too long to calculate.");
        // The count of work ends it, not the clock.
        assert!(start.elapsed().as_secs() < 50, "{formula}");
    }
}

#[test]
fn large_formulas_that_people_use_are_calculated() {
    let mut book = book(&[(
        "S",
        &[
            (
                "A1",
                "=LET(a,SEQUENCE(20000),SUM(MAP(a,LAMBDA(i,INDEX(a,i)*2))))",
            ),
            ("A2", "=SUM(LEN(SEQUENCE(100000)&REPT(\"x\",100)))"),
            ("A3", "=LEN(SUBSTITUTE(REPT(\"ab\",10000),\"b\",\"cd\"))"),
            (
                "A4",
                "=SUBSTITUTE(REPT(\"a\",32000),\"a\",REPT(\"b\",32000))",
            ),
            ("A5", "=REDUCE(0,SEQUENCE(200000),LAMBDA(a,b,a+b))"),
        ],
    )]);
    assert_eq!(recalculate(&mut book, Scope::All).kept, []);
    let values: Vec<_> = (0..5)
        .map(|row| show(&book.sheets[0].cell(row, 0).unwrap().value))
        .collect();
    let expected = ["400020000", "10488895", "30000", "#VALUE!", "20000100000"];
    assert_eq!(values, expected);
}

#[test]
fn arrays_grow_shrink_and_do_not_overwrite() {
    let mut book = book(&[(
        "S",
        &[
            ("A1", "1"),
            ("A2", "2"),
            ("A3", "3"),
            ("C1", "=FILTER(A1:A3,A1:A3>0)"),
        ],
    )]);
    let cell = book.sheets[0].cell_mut(0, 2);
    cell.extra_mut().array = Some(Area::cell(0, 2));
    cell.extra_mut().spills = true;
    recalculate(&mut book, Scope::All);
    assert_eq!(show(&book.sheets[0].cell(2, 2).unwrap().value), "3");
    book.sheets[0].cell_mut(2, 0).value = Value::Number(-3.0);
    let outcome = recalculate(&mut book, Scope::Changed(&[(0, Area::cell(2, 0))]));
    assert_eq!(outcome.changed, [(0, 0, 2), (0, 2, 2)]);
    assert!(book.sheets[0].cell(2, 2).unwrap().value.is_empty());
    book.sheets[0].cell_mut(1, 2).value = Value::text("mine");
    // Text typed over the array belongs to the array's cells until the editor clears them.
    book.sheets[0].cell_mut(0, 2).extra_mut().array = Some(Area::cell(0, 2));
    recalculate(&mut book, Scope::All);
    assert_eq!(show(&book.sheets[0].cell(0, 2).unwrap().value), "#SPILL!");
    assert_eq!(show(&book.sheets[0].cell(1, 2).unwrap().value), "\"mine\"");
}

#[test]
fn names_without_dollar_signs_count_from_their_cell() {
    let mut book = book(&[("S", &[("A1", "1"), ("A2", "2"), ("C2", "=Left*10")])]);
    book.names.push(DefinedName {
        name: "Left".into(),
        sheet: None,
        formula: "S!XFC1".into(),
        hidden: false,
        comment: String::new(),
    });
    // Seen from A1, two columns to the left runs over the edge and comes back on the right.
    recalculate(&mut book, Scope::All);
    assert_eq!(show(&book.sheets[0].cell(1, 2).unwrap().value), "20");
}

/// Whatever a function is given, it answers with a value or an error.
#[test]
fn no_arguments_break_a_function() {
    const ARGUMENTS: &[&str] = &[
        "",
        "0",
        "1",
        "2",
        "3",
        "-1",
        "0.5",
        "-2.5",
        "15",
        "16",
        "255",
        "1E9",
        "-1E9",
        "1E15",
        "1E300",
        "-1E300",
        "1E-300",
        "45292",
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
        "\"yyyy-mm-dd\"",
        "\"#,##0.00\"",
        "\"2024-02-30\"",
        "#N/A",
        "{1,2,3}",
        "{1;2}",
        "{1,2;3,4}",
        "{1,2,3;4,5,6}",
        "{\"a\",TRUE;#N/A,0}",
        "A1",
        "A1:A6",
        "B2:B5",
        "A1:D6",
        "A2:D2",
        "Z90:Z95",
        "F:F",
        "2:2",
        "XFD1048576",
        "LAMBDA(x,x)",
        "LAMBDA(a,b,a+b)",
        "SEQUENCE(3)",
        "SEQUENCE(2,3)",
    ];
    let rounds: usize = std::env::var("ROUNDS").map_or(12, |r| r.parse().unwrap());
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |count: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % count as u64) as usize
    };
    let mut broken = Vec::new();
    for function in super::functions::all() {
        let most = function.max.min(function.min + 5);
        for _ in 0..rounds {
            let count = function.min + next(most - function.min + 1);
            let arguments: Vec<&str> = (0..count)
                .map(|_| ARGUMENTS[next(ARGUMENTS.len())])
                .collect();
            let formula = format!("{}({})", function.name, arguments.join(","));
            let mut book = sales();
            let cell = book.sheets[0].cell_mut(20, 10);
            cell.formula = Some(formula.as_str().into());
            cell.extra_mut().array = Some(Area::cell(20, 10));
            cell.extra_mut().spills = true;
            let start = std::time::Instant::now();
            let run = std::panic::AssertUnwindSafe(|| recalculate(&mut book, Scope::All));
            if std::panic::catch_unwind(run).is_err() {
                broken.push(formula);
            } else if start.elapsed().as_secs() > 5 {
                broken.push(format!("slow: {formula}"));
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}
