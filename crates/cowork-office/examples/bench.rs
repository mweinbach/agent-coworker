use cowork_office::sheets::{self, convert::edit_file, edit::parse_ops, layout, write};
use serde_json::json;
use std::time::Instant;
fn main() {
    for rows in [1_000usize, 20_000, 100_000] {
        let values: Vec<_> = (0..rows)
            .map(|r| {
                json!([
                    format!("Item {r}"),
                    r,
                    r as f64 * 1.5,
                    format!("=B{0}*C{0}", r + 1),
                    "2026-01-31",
                    "text",
                    5,
                    6,
                    7,
                    8
                ])
            })
            .collect();
        let blank = write::blank_xlsx(&["S".to_owned()]).unwrap();
        let ops = parse_ops(&json!([{"op":"set","range":"S!A1","values":values}])).unwrap();
        let t = Instant::now();
        let big = edit_file(&blank, "a.xlsx", "a.xlsx", &ops, None)
            .unwrap()
            .bytes;
        println!("{rows}: create {:?} size {}", t.elapsed(), big.len());
        let t = Instant::now();
        let b = sheets::read(&big, "a.xlsx").unwrap();
        println!("  read {:?}", t.elapsed());
        let ops = parse_ops(&json!([{"op":"set","range":"S!B2","value":7}])).unwrap();
        let t = Instant::now();
        edit_file(&big, "a.xlsx", "a.xlsx", &ops, None).unwrap();
        println!("  edit {:?}", t.elapsed());
        let ops = parse_ops(&json!([{"op":"insert_rows","sheet":"S","at":2}])).unwrap();
        let t = Instant::now();
        edit_file(&big, "a.xlsx", "a.xlsx", &ops, None).unwrap();
        println!("  insert {:?}", t.elapsed());
        let t = Instant::now();
        let c = b.clone();
        println!("  clone {:?} {}", t.elapsed(), c.sheets.len());
        let t = Instant::now();
        layout::range(
            &big,
            "a.xlsx",
            Some("S"),
            None,
            cowork_office::render::PageSelection { first: 0, count: 1 },
        )
        .unwrap();
        println!("  range {:?}", t.elapsed());
    }
}
