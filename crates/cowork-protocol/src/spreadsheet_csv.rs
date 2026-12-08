//! Shared CSV addressing rules. Desktop previews and the patch writer must
//! count the same rows, including blank records and Excel separator directives.

pub struct CsvDialect<'a> {
    pub delimiter: char,
    pub preamble: &'a str,
    pub content: &'a str,
}

pub fn read_csv_dialect(raw: &str) -> CsvDialect<'_> {
    let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if let Some(after_sep) = content.strip_prefix("sep=") {
        let mut chars = after_sep.chars();
        if let Some(delim) = chars.next() {
            let rest = chars.as_str();
            if let Some(body) = rest.strip_prefix("\r\n") {
                let pre_len = content.len() - body.len();
                return CsvDialect {
                    delimiter: delim,
                    preamble: &content[..pre_len],
                    content: body,
                };
            } else if let Some(body) = rest.strip_prefix('\n').or_else(|| rest.strip_prefix('\r')) {
                let pre_len = content.len() - body.len();
                return CsvDialect {
                    delimiter: delim,
                    preamble: &content[..pre_len],
                    content: body,
                };
            }
        }
    }

    let candidates = [',', '\t', ';', '|'];
    let mut counts = [0usize; 4];
    let mut in_quotes = false;
    for ch in content.chars().take(1_024) {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && let Some(pos) = candidates.iter().position(|&c| c == ch) {
            counts[pos] += 1;
        }
    }
    let mut delimiter = ',';
    let mut largest = 0usize;
    for (idx, &count) in counts.iter().enumerate() {
        if count > largest {
            largest = count;
            delimiter = candidates[idx];
        }
    }
    CsvDialect {
        delimiter,
        preamble: "",
        content,
    }
}

/// Stream decoded records, retaining at most `column_limit` cells per row.
/// The second callback argument is the column count before clipping.
pub fn visit_rows(
    text: &str,
    delimiter: char,
    column_limit: usize,
    mut visit: impl FnMut(Vec<String>, usize),
) {
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut columns = 0;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                chars.next();
                if columns < column_limit {
                    field.push('"');
                }
            } else {
                in_quotes = !in_quotes;
            }
        } else if !in_quotes && (ch == delimiter || ch == '\r' || ch == '\n') {
            if columns < column_limit {
                row.push(std::mem::take(&mut field));
            }
            columns += 1;
            if ch != delimiter {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                visit(std::mem::take(&mut row), columns);
                columns = 0;
            }
        } else if columns < column_limit {
            field.push(ch);
        }
    }
    if !field.is_empty() || columns != 0 {
        if columns < column_limit {
            row.push(field);
        }
        visit(row, columns + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capped_preview_preserves_patch_coordinates() {
        let d = read_csv_dialect(
            "\u{feff}sep=;\r\nname;comment;hidden\r\n\r\nAda;\"one;two\nthree\";last",
        );
        assert_eq!(d.delimiter, ';');
        let mut rows = vec![];
        visit_rows(d.content, d.delimiter, 2, |row, count| {
            rows.push((row, count))
        });
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].1, 3);
        assert_eq!(rows[1].0, vec![""]);
        assert_eq!(rows[2].0, vec!["Ada", "one;two\nthree"]);
        assert_eq!(rows[2].1, 3);
    }
}
