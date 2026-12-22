//! Number formats, as codes that Excel reads.

use std::collections::HashMap;

use crate::sheets::styles::hex;
use crate::sheets::xml::Element;

const MAX_DIGITS: usize = 20;
/// The longest code that Excel accepts.
const MAX_CODE: usize = 255;

/// The code of a number style. Its other sections are in styles of their own.
pub fn format_code(style: &Element, all: &HashMap<String, Element>) -> String {
    let mut sections: Vec<String> = Vec::new();
    let is_text = style.local() == "text-style";
    for map in style.all("map").take(if is_text { 3 } else { 2 }) {
        let part = map.attr("style:apply-style-name").and_then(|n| all.get(&n));
        let Some(part) = part.map(section) else {
            continue;
        };
        let condition = map.attr("style:condition").unwrap_or_default();
        let condition = condition.replace("value()", "").replace("!=", "<>");
        let condition: String = condition.split_whitespace().collect();
        // The signs that Excel expects in these places go without saying.
        let is_usual = matches!(
            (sections.len(), condition.as_str()),
            (0, ">=0" | ">0") | (1, "<0") | (2, "=0")
        );
        sections.push(if is_usual {
            part
        } else {
            format!("[{condition}]{part}")
        });
    }
    sections.push(section(style));
    let code = sections.join(";");
    if code.len() > MAX_CODE {
        "General".into()
    } else {
        code
    }
}

/// Text that stands in a format as it is.
fn literal(text: &str, plain: &str) -> String {
    if text.chars().all(|c| plain.contains(c)) {
        text.to_owned()
    } else {
        format!("\"{}\"", text.replace('"', ""))
    }
}

/// One section of a number format.
fn section(e: &Element) -> String {
    let plain = match e.local() {
        "date-style" | "time-style" => " -/:.,",
        "percentage-style" => " -()$%",
        _ => " -()$",
    };
    let mut out = String::new();
    let is_long = |e: &Element| e.attr("number:style").as_deref() == Some("long");
    for part in e.elements() {
        match part.local() {
            "text" => out.push_str(&literal(&part.text(), plain)),
            "currency-symbol" => {
                let symbol = part.text();
                if symbol == "$" {
                    out.push('$');
                } else if !symbol.contains([']', '-', '[']) {
                    out.push_str(&format!("[${symbol}]"));
                } else {
                    out.push_str(&literal(&symbol, ""));
                }
            }
            "text-content" => out.push('@'),
            "fill-character" => {
                if let Some(c) = part.text().chars().next() {
                    out.push('*');
                    out.push(c);
                }
            }
            "boolean" => out.push_str("General"),
            "number" | "scientific-number" => push_number(part, &mut out),
            "fraction" => push_fraction(part, &mut out),
            "day" => out.push_str(if is_long(part) { "dd" } else { "d" }),
            "month" => out.push_str(match (part.flag("number:textual", false), is_long(part)) {
                (true, true) => "mmmm",
                (true, false) => "mmm",
                (false, true) => "mm",
                (false, false) => "m",
            }),
            "year" => out.push_str(if is_long(part) { "yyyy" } else { "yy" }),
            "day-of-week" => out.push_str(if is_long(part) { "dddd" } else { "ddd" }),
            "hours" | "minutes" | "seconds" => push_time(part, e, &mut out),
            "am-pm" => out.push_str("AM/PM"),
            _ => {}
        }
    }
    let color = e
        .child("text-properties")
        .and_then(|p| p.attr("fo:color"))
        .and_then(|c| hex(&c));
    if out.is_empty() {
        out.push_str("General");
    }
    if let Some(name) = color.and_then(color_name) {
        out.insert_str(0, &format!("[{name}]"));
    }
    out
}

fn color_name(color: [u8; 3]) -> Option<&'static str> {
    Some(match color {
        [255, 0, 0] => "Red",
        [0, 0, 255] => "Blue",
        [0, 255, 0] => "Green",
        [255, 255, 0] => "Yellow",
        [255, 0, 255] => "Magenta",
        [0, 255, 255] => "Cyan",
        [255, 255, 255] => "White",
        _ => return None,
    })
}

fn push_time(part: &Element, style: &Element, out: &mut String) {
    let is_long = part.attr("number:style").as_deref() == Some("long");
    let (short, long) = match part.local() {
        "hours" => ("h", "hh"),
        "minutes" => ("m", "mm"),
        _ => ("s", "ss"),
    };
    let text = if is_long { long } else { short };
    // The first part of a duration goes on after its usual end.
    let is_first = style
        .elements()
        .find(|p| matches!(p.local(), "hours" | "minutes" | "seconds"))
        .is_some_and(|first| std::ptr::eq(first, part));
    if is_first && !style.flag("number:truncate-on-overflow", true) {
        out.push_str(&format!("[{text}]"));
    } else {
        out.push_str(text);
    }
    let places = part.index("number:decimal-places").unwrap_or(0).min(3);
    if part.local() == "seconds" && places > 0 {
        out.push('.');
        out.push_str(&"0".repeat(places));
    }
}

fn push_number(part: &Element, out: &mut String) {
    let count = |name: &str| part.index(name).map(|n| n.min(MAX_DIGITS));
    let places = count("number:decimal-places");
    let whole = count("number:min-integer-digits").unwrap_or(0);
    let is_scientific = part.local() == "scientific-number";
    let is_grouped = part.flag("number:grouping", false);
    let embedded: Vec<(usize, String)> = part
        .all("embedded-text")
        .take(MAX_DIGITS)
        .filter_map(|t| Some((t.index("number:position")?.min(MAX_DIGITS), t.text())))
        .collect();
    if places.is_none() && !is_scientific && !is_grouped && whole < 2 && embedded.is_empty() {
        out.push_str("General");
        return;
    }
    let places = places.unwrap_or(0);
    // Digits that are left out when they are zero.
    let is_open = part.attr("number:decimal-replacement").as_deref() == Some("");
    let fixed = count("number:min-decimal-places")
        .or_else(|| count("loext:min-decimal-places"))
        .unwrap_or(if is_open { 0 } else { places })
        .min(places);
    let interval = count("number:exponent-interval").or_else(|| count("loext:exponent-interval"));
    let interval = interval.filter(|i| is_scientific && *i > 1);
    let mut digits = "0".repeat(whole);
    let least = if is_grouped { 4 } else { interval.unwrap_or(1) };
    let reach = embedded.iter().map(|e| e.0 + 1).max().unwrap_or(0);
    while digits.len() < least.max(reach) {
        digits.insert(0, '#');
    }
    let count = digits.len();
    for (i, digit) in digits.chars().enumerate() {
        out.push(digit);
        let left = count - i - 1;
        if is_grouped && left > 0 && left.is_multiple_of(3) {
            out.push(',');
        }
        for (_, text) in embedded.iter().filter(|e| e.0 == left && left > 0) {
            out.push_str(&literal(text, " -()"));
        }
    }
    let factor = part.number("number:display-factor").unwrap_or(1.0);
    if places > 0 {
        out.push('.');
        out.push_str(&"0".repeat(fixed));
        out.push_str(&"#".repeat(places - fixed));
    }
    if factor >= 1_000.0 {
        let thousands = (factor.log10() / 3.0).round().clamp(1.0, 4.0) as usize;
        out.push_str(&",".repeat(thousands));
    }
    if is_scientific {
        let is_forced = part.flag("number:forced-exponent-sign", true)
            && part.flag("loext:forced-exponent-sign", true);
        out.push_str(if is_forced { "E+" } else { "E-" });
        let count = part.index("number:min-exponent-digits").unwrap_or(1);
        out.push_str(&"0".repeat(count.clamp(1, 5)));
    }
}

fn push_fraction(part: &Element, out: &mut String) {
    let count = |name: &str| part.index(name).map(|n| n.min(MAX_DIGITS));
    if let Some(whole) = count("number:min-integer-digits") {
        out.push_str(if whole == 0 { "#" } else { "0" });
        out.push(' ');
    }
    out.push_str(&"?".repeat(count("number:min-numerator-digits").unwrap_or(1).max(1)));
    out.push('/');
    match part.index("number:denominator-value") {
        Some(value) if (1..=9_999).contains(&value) => out.push_str(&value.to_string()),
        _ => out.push_str(&"?".repeat(count("number:min-denominator-digits").unwrap_or(1).max(1))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::xml::Document;

    fn code(xml: &str) -> String {
        let root = Document::parse(&format!("<a>{xml}</a>")).unwrap().root;
        let named = root.elements().skip(1).cloned();
        let all = named.map(|e| (e.attr("style:name").unwrap(), e)).collect();
        format_code(root.elements().next().unwrap(), &all)
    }

    #[test]
    fn formats_become_codes_for_excel() {
        let number = r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/>"#;
        for (xml, expected) in [
            (
                format!(r##"<number:currency-style><style:text-properties fo:color="#ff0000"/><number:text>-</number:text><number:currency-symbol>€</number:currency-symbol>{number}<style:map style:condition="value()&gt;=0" style:apply-style-name="P"/></number:currency-style><number:currency-style style:name="P"><number:currency-symbol>€</number:currency-symbol>{number}</number:currency-style>"##),
                "[$€]#,##0.00;[Red]-[$€]#,##0.00",
            ),
            (
                r#"<number:number-style><number:number number:min-integer-digits="1"/></number:number-style>"#.into(),
                "General",
            ),
            (
                r#"<number:number-style><number:number number:decimal-places="0" number:min-integer-digits="1"/><number:text> % of all, kg</number:text></number:number-style>"#.into(),
                "0\" % of all, kg\"",
            ),
            (
                r#"<number:number-style><number:number number:decimal-places="0" number:min-integer-digits="9"><number:embedded-text number:position="4">-</number:embedded-text><number:embedded-text number:position="6">-</number:embedded-text></number:number></number:number-style>"#.into(),
                "000-00-0000",
            ),
            (
                r#"<number:time-style number:truncate-on-overflow="false"><number:hours number:style="long"/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long" number:decimal-places="1"/></number:time-style>"#.into(),
                "[hh]:mm:ss.0",
            ),
            (
                r#"<number:date-style><number:day/><number:text>. </number:text><number:month number:style="long" number:textual="true"/><number:text> </number:text><number:year number:style="long"/></number:date-style>"#.into(),
                "d. mmmm yyyy",
            ),
            (
                r#"<number:number-style><number:fraction number:min-integer-digits="0" number:min-numerator-digits="1" number:denominator-value="8"/></number:number-style>"#.into(),
                "# ?/8",
            ),
            (
                r#"<number:number-style><number:scientific-number number:decimal-places="1" number:min-integer-digits="1" number:min-exponent-digits="1" number:exponent-interval="3"/></number:number-style>"#.into(),
                "##0.0E+0",
            ),
            (
                r#"<number:number-style><number:number number:decimal-places="1" number:min-integer-digits="1" number:display-factor="1000000"/><style:map style:condition="value()&lt;100" style:apply-style-name="P"/></number:number-style><number:number-style style:name="P"><number:number number:decimal-places="0" number:min-integer-digits="1"/></number:number-style>"#.into(),
                "[<100]0;0.0,,",
            ),
        ] {
            assert_eq!(code(&xml), expected);
        }
    }
}
