//! Source edits are ordinary Rune undo steps. The original text is never rebuilt
//! to apply a local formatting command.
use rune::TextEdit;

use super::{MarkdownFormatKind, MarkdownFormatStep};

pub(super) fn without_checkbox(body: &str) -> &str {
    ["[ ] ", "[x] ", "[X] "]
        .iter()
        .find_map(|prefix| body.strip_prefix(*prefix))
        .unwrap_or(body)
}

pub(super) fn inline_format(
    value: &str,
    start: usize,
    end: usize,
    kind: MarkdownFormatKind,
) -> MarkdownFormatStep {
    let selected = &value[start..end];
    let marker = match kind {
        MarkdownFormatKind::Bold => "**",
        MarkdownFormatKind::Italic => "*",
        MarkdownFormatKind::InlineCode => "`",
        _ => unreachable!(),
    };
    let width = marker.len();
    // After the first toggle the selection excludes the markers. A second
    // toggle must remove the surrounding pair, including at an empty caret.
    let before = &value[..start];
    let after = &value[end..];
    let has_outer_pair = before.ends_with(marker)
        && after.starts_with(marker)
        && (kind != MarkdownFormatKind::Italic
            || !before.ends_with("**")
            || before.ends_with("***"));
    if has_outer_pair {
        return MarkdownFormatStep {
            replace_start: start - width,
            replace_end: end + width,
            replacement: selected.to_string(),
            selection_start: start - width,
            selection_end: end - width,
        };
    }
    if selected.len() > 2 * width
        && selected.starts_with(marker)
        && selected.ends_with(marker)
        && (kind != MarkdownFormatKind::Italic || !selected.starts_with("**"))
    {
        return MarkdownFormatStep {
            replace_start: start,
            replace_end: end,
            replacement: selected[width..selected.len() - width].to_string(),
            selection_start: start,
            selection_end: end - 2 * width,
        };
    }
    MarkdownFormatStep {
        replace_start: start,
        replace_end: end,
        replacement: format!("{marker}{selected}{marker}"),
        selection_start: start + width,
        selection_end: end + width,
    }
}

pub(super) fn insert_link(value: &str, start: usize, end: usize) -> MarkdownFormatStep {
    let selected = &value[start..end];
    let destination = selected.starts_with("https://") || selected.starts_with("http://");
    let label = if selected.is_empty() || destination {
        "text"
    } else {
        selected
    };
    let href = if destination { selected } else { "https://" };
    let (selection_start, selection_end) = if destination || selected.is_empty() {
        (start + 1, start + 1 + label.len())
    } else {
        let href_start = start + label.len() + 3;
        (href_start, href_start + href.len())
    };
    MarkdownFormatStep {
        replace_start: start,
        replace_end: end,
        replacement: format!("[{label}]({href})"),
        selection_start,
        selection_end,
    }
}

/// Continue the list and its indentation until the user presses Return on an
/// empty item. Only inspect the text of the current line during normal typing.
pub(super) fn markdown_enter(edit: &mut TextEdit) {
    let (a, b) = edit.range();
    let line_start = edit.text[..a].rfind('\n').map_or(0, |n| n + 1);
    let prefix = &edit.text[line_start..a];
    let content = prefix.trim_start_matches([' ', '\t']);
    let indent = &prefix[..prefix.len() - content.len()];
    let Some((next, rest)) = list_prefix(content) else {
        edit.insert(&format!("\n{indent}"));
        return;
    };
    let tail = edit.text[b..].split('\n').next().unwrap_or_default();
    if rest.trim().is_empty() && tail.trim().is_empty() {
        let end = b + tail.trim_end_matches('\r').len();
        edit.undo_group(|edit| {
            edit.set_selection(line_start, end);
            edit.insert("");
        });
    } else {
        edit.insert(&format!("\n{indent}{next}"));
    }
}

fn list_prefix(content: &str) -> Option<(String, &str)> {
    if let Some(mark) = ["- ", "* ", "+ ", "> "]
        .into_iter()
        .find(|m| content.starts_with(m))
    {
        let tail = &content[mark.len()..];
        let body = without_checkbox(tail);
        let next = if body.len() != tail.len() {
            format!("{mark}[ ] ")
        } else {
            mark.to_owned()
        };
        return Some((next, body));
    }
    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let number = content[..digits].parse::<u32>().ok()?;
    let mark = content.get(digits..digits + 2)?;
    matches!(mark, ". " | ") ").then(|| (format!("{}{mark}", number + 1), &content[digits + 2..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::chat::canvas::apply_format_to_text_edit;

    #[test]
    fn toggling_selected_format_keeps_the_original_selection_and_history() {
        for (kind, wrapped) in [
            (MarkdownFormatKind::Bold, "**café**"),
            (MarkdownFormatKind::Italic, "*café*"),
            (MarkdownFormatKind::InlineCode, "`café`"),
        ] {
            let mut e = TextEdit::new("café");
            e.set_selection(0, e.text.len());
            apply_format_to_text_edit(&mut e, kind);
            assert_eq!(e.text, wrapped);
            assert_eq!(e.selected(), "café");
            apply_format_to_text_edit(&mut e, kind);
            assert_eq!(e.text, "café");
            assert_eq!(e.selected(), "café");
            e.undo();
            assert_eq!(e.text, wrapped);
            assert_eq!(e.selected(), "café");
            e.redo();
            assert_eq!(e.text, "café");
        }
    }

    #[test]
    fn enter_continues_lists_then_exits_a_blank_item_as_one_undo_step() {
        for (initial, continued) in [
            ("    - résumé", "    - "),
            ("- [x] done", "- [ ] "),
            ("  9. nine", "  10. "),
            ("3) item", "4) "),
            ("> quote", "> "),
        ] {
            let mut edit = TextEdit::new(initial);
            markdown_enter(&mut edit);
            let expected = format!("{initial}\n{continued}");
            assert_eq!(edit.text, expected);
            markdown_enter(&mut edit);
            assert_eq!(edit.text, format!("{initial}\n"));
            edit.undo();
            assert_eq!(edit.text, expected);
            assert_eq!(edit.focus, expected.len());
        }
    }

    #[test]
    fn heading_caret_and_link_destination_do_not_replace_the_selected_body() {
        let mut edit = TextEdit::new("café");
        apply_format_to_text_edit(&mut edit, MarkdownFormatKind::H2);
        edit.insert("!");
        assert_eq!(edit.text, "## café!");
        edit.set_selection(3, 8);
        apply_format_to_text_edit(&mut edit, MarkdownFormatKind::Link);
        assert_eq!(edit.selected(), "https://");
        edit.insert("https://example.com");
        assert_eq!(edit.text, "## [café](https://example.com)!");
    }
}
