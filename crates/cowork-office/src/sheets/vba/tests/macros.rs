//! Whole macros of the kinds that people keep in their workbooks. They are in the folder "macros".

use super::super::ModuleKind::{Class, Standard};
use super::super::run_macro;
use super::excel::{Ran, cells, formula, sales_with, save};
use super::{TEST_LIMITS, TestHost};

pub(super) const SAMPLES: &str = include_str!("macros/samples.bas");

/// Runs one of the macros on the workbook with the sales.
fn after(name: &str) -> Ran {
    let modules = [
        ("Samples", Standard, SAMPLES),
        ("Order", Class, include_str!("macros/Order.cls")),
        ("OrderBook", Class, include_str!("macros/OrderBook.cls")),
    ];
    let bytes = sales_with(&modules);
    let mut host = TestHost::default();
    let outcome = run_macro(&bytes, "Sales.xlsm", name, &mut host, TEST_LIMITS)
        .unwrap_or_else(|fault| panic!("{name}: {fault}"));
    let bytes = if outcome.ops.is_empty() {
        bytes
    } else {
        save(&bytes, &serde_json::to_value(&outcome.ops).unwrap())
    };
    let book = crate::sheets::read(&bytes, "a.xlsm").unwrap();
    Ran {
        book,
        bytes,
        outcome,
        lines: host.lines,
        shown: host.shown,
    }
}

fn prints(name: &str, expected: &[&str]) {
    assert_eq!(after(name).lines, expected, "{name}");
}

/// Runs a macro and compares cells of the second sheet.
fn fills(name: &str, area: &str, expected: &str) {
    assert_eq!(cells(&after(name).book, "Other", area), expected, "{name}");
}

#[test]
fn data_is_cleaned_up() {
    fills(
        "CleanUpData",
        "A1:C5",
        "Customer|Mail|Amount/Anna Smith|anna@example.com|1,200.50/Bob Jones|bob@example.com|/Cy Young|cy@example.com|-35.00/||",
    );
}

#[test]
fn a_sheet_is_split_by_a_column() {
    let ran = after("SplitByCity");
    let names: Vec<_> = ran.book.sheets.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["Data", "Other", "Rome", "Oslo", "Bonn"]);
    let rome = "Name|City|Units|Price/Pears|Rome|4|2.5/Plums|Rome|7|3";
    assert_eq!(cells(&ran.book, "Rome", "A1:D3"), rome);
    assert_eq!(cells(&ran.book, "Bonn", "A2:D2"), "Figs|Bonn|1|8");
}

#[test]
fn sheets_are_consolidated() {
    fills(
        "ConsolidateSheets",
        "A1:C8",
        "Sheet|Item|Sum/Q1|x1|10/Q1|y1|100/Q2|x2|20/Q2|y2|200/Q3|x3|30/Q3|y3|300/Total||660",
    );
}

#[test]
fn lists_are_summed_compared_and_turned() {
    fills(
        "TotalsByCity",
        "A1:B4",
        "City|Total/Rome|31.00/Oslo|12.50/Bonn|8.00",
    );
    prints("UniqueNames", &["Rome, Oslo, Bonn without 3 "]);
    prints("CompareLists", &["cow dog|ant bee|eel"]);
    fills(
        "UnpivotMonths",
        "A1:C6",
        "Pens|Jan|5/Pens|Mar|7/Ink|Jan|1/Ink|Feb|2/Ink|Mar|3/||",
    );
    prints("MarkRome", &[" 2 $B$2"]);
}

#[test]
fn papers_are_numbered_and_calculated() {
    fills(
        "NumberInvoices",
        "A1:B4",
        "INV-2024-0098|/INV-2024-0099|2024-02-01/INV-2024-0100|2024-02-02/INV-2024-0101|2024-02-03",
    );
    prints(
        "PriceWithTax",
        &[
            "19.99 + 3.80 = $23.79",
            "0.05 + 0.01 = $0.06",
            "1234.565 + 234.57 = $1,469.14",
        ],
    );
    let loan = after("LoanSchedule");
    assert_eq!(loan.lines, ["307.54"]);
    assert_eq!(
        cells(&loan.book, "Other", "A1:D5"),
        "Month|Interest|Principal|Balance/1|12|295.54|904.46/2|9.04|298.49|605.97/3|6.06|301.48|304.49/4|3.04|304.49|0"
    );
}

#[test]
fn amounts_are_written_in_words() {
    prints(
        "WriteAmounts",
        &[
            "Zero Dollars",
            "Thirteen Dollars",
            "Eighty-Five Dollars",
            "One Hundred Dollars",
            "Three Hundred Forty-Two Dollars",
            "One Thousand Fifteen Dollars",
            "One Million Dollars",
            "Nine Hundred Eighty-Seven Million Six Hundred Fifty-Four Thousand Three Hundred Twenty-One Dollars and 07/100",
        ],
    );
    prints("RomanYears", &["IV 4 MCMXCIX 1999 MMXXIV 2024 "]);
}

#[test]
fn calendars_are_filled() {
    fills(
        "MonthCalendar",
        "A1:G7",
        "February 2024||||||/Mon|Tue|Wed|Thu|Fri|Sat|Sun/|||1|2|3|4/5|6|7|8|9|10|11/12|13|14|15|16|17|18/19|20|21|22|23|24|25/26|27|28|29|||",
    );
    prints("WorkingDays", &[" 20  23  24 "]);
}

#[test]
fn values_are_sorted_and_found() {
    fills(
        "SortUnits",
        "A1:C4",
        "Apples|Oslo|10/Plums|Rome|7/Pears|Rome|4/Figs|Bonn|1",
    );
    prints("SortManyNumbers", &["sortedTrue-1 "]);
    prints(
        "Primes",
        &["2 3 5 7 11 13 17 19 23 29 31 37 41 43 47 53 59 61 67 71 73 79 83 89 97"],
    );
    fills("MultiplyMatrices", "B2:C3", "20|26/40|52");
}

#[test]
fn procedures_call_themselves() {
    prints(
        "Recursion",
        &[" 31  2432902008176640000  1548008755920  21 abc acb bac bca cab cba "],
    );
}

#[test]
fn text_is_taken_apart() {
    prints(
        "ParseSettings",
        &["name:Box,size:10x20x30,color:dark; blue,flag:True, 40 "],
    );
    prints(
        "FindContacts",
        &[
            "ann at shop.example (5)",
            "bob.b at mail.example (39)",
            "Ann (ann@shop.example, 555 0100), Bob: bob.b@mail.example / 555 0199.",
        ],
    );
    prints(
        "SecretText",
        &["Khoor, Zruog! Hello, World! TrueFalse", "cba 3 100101 37 "],
    );
}

#[test]
fn machines_go_from_state_to_state() {
    prints("TrafficLight", &["RRGYRRG 3 "]);
    fills(
        "ReadCsv",
        "A1:C3",
        "id|name|note/1|Smith, Ann|said \"hi\"/2|Bob|",
    );
    prints(
        "Calculator",
        &[
            "1+2*3 = 7",
            "(1+2)*3 = 9",
            "-4 ^ 2 / 8 = -2",
            "2*(3-(4-10))/3 = 6",
            "7 / 0 = error: Division by zero.",
            "2 + ) = error: Unexpected )",
        ],
    );
    prints("ReadJson", &["Box 3 -300 TrueTrue", " 7  8 Collection"]);
}

#[test]
fn records_and_classes_hold_data() {
    prints(
        "GradeBook",
        &["Ann 87.0 A", "Bob 74.0 B", "Cy 61.0 C", "ANNAnn"],
    );
    prints(
        "TakeOrders",
        &[
            " 4  21 Apples 51.5 ",
            " 67.5 Figs",
            "Order: Units must not be negative",
            "True",
            "closed with 4 ",
        ],
    );
    prints("FirstInFirstOut", &[" 4  8  9  21  6  22  1  16 "]);
}

#[test]
fn errors_are_handled_and_tried_again() {
    prints(
        "SafeWork",
        &[
            "[9][91][13]fine ",
            "Not yet 1 Not yet 2 worked after 3 True",
        ],
    );
}

#[test]
fn a_report_is_built() {
    let ran = after("BuildReport");
    assert_eq!(ran.book.sheets[0].name, "Report");
    assert_eq!(
        cells(&ran.book, "Report", "A1:C7"),
        "Sales report||/||/Name|Units|Amount/Pears|4|$10.00/Apples|10|$12.50/Plums|7|$21.00/Total|21|$43.50"
    );
    assert_eq!(formula(&ran.book, "Report", "C7"), "SUM(C$4:C6)");
}
