//! Writes the model as HTML that word processors, mail programs, and browsers read.

use std::fmt::Write as _;

use super::{
    Align, Block, Cell, Inline, Kind, ListMark, Look, Paragraph, Picture, Rich, Table,
    VerticalAlign,
};

/// The content as an HTML fragment. Pictures are in it.
pub fn write(rich: &Rich) -> String {
    let mut out = String::new();
    blocks(&mut out, &rich.blocks);
    out
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn color([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn side(align: Align) -> &'static str {
    match align {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "justify",
    }
}

fn blocks(out: &mut String, blocks: &[Block]) {
    let mut lists: Vec<ListMark> = Vec::new();
    for block in blocks {
        let mark = match block {
            Block::Paragraph(p) => p.list,
            _ => None,
        };
        let Some(mark) = mark else {
            close_lists(out, &mut lists, 0);
            match block {
                Block::Paragraph(p) => paragraph(out, p),
                Block::Table(t) => table(out, t),
                Block::Rule => out.push_str("<hr>"),
            }
            continue;
        };
        let Block::Paragraph(content) = block else {
            continue;
        };
        let depth = usize::from(mark.level) + 1;
        if mark.continues && lists.len() == depth {
            paragraph(out, content);
            continue;
        }
        close_lists(out, &mut lists, depth);
        let goes_on = lists.len() == depth
            && lists[depth - 1].ordered == mark.ordered
            && lists[depth - 1].list == mark.list
            && mark.start.is_none();
        if goes_on {
            out.push_str("</li>");
        } else if lists.len() == depth {
            close_lists(out, &mut lists, depth - 1);
        }
        while lists.len() < depth {
            // A level that was skipped has no items of its own.
            let is_last = lists.len() + 1 == depth;
            let tag = if mark.ordered { "ol" } else { "ul" };
            match mark.start.filter(|_| is_last) {
                Some(start) => _ = write!(out, "<{tag} start=\"{start}\">"),
                None => _ = write!(out, "<{tag}>"),
            }
            if !is_last {
                out.push_str("<li style=\"list-style-type:none\">");
            }
            lists.push(mark);
        }
        out.push_str("<li>");
        paragraph(out, content);
    }
    close_lists(out, &mut lists, 0);
}

fn close_lists(out: &mut String, lists: &mut Vec<ListMark>, depth: usize) {
    while lists.len() > depth {
        if let Some(list) = lists.pop() {
            out.push_str(if list.ordered {
                "</li></ol>"
            } else {
                "</li></ul>"
            });
        }
    }
}

fn paragraph(out: &mut String, paragraph: &Paragraph) {
    let (tag, class) = match paragraph.kind {
        Kind::Body => ("p", ""),
        Kind::Title => ("p", " class=\"MsoTitle\""),
        Kind::Subtitle => ("p", " class=\"MsoSubtitle\""),
        Kind::Heading(1) => ("h1", ""),
        Kind::Heading(2) => ("h2", ""),
        Kind::Heading(3) => ("h3", ""),
        Kind::Heading(4) => ("h4", ""),
        Kind::Heading(5) => ("h5", ""),
        Kind::Heading(_) => ("h6", ""),
        Kind::Quote => ("blockquote", ""),
        Kind::Code => ("pre", ""),
    };
    _ = write!(out, "<{tag}{class}");
    if paragraph.right_to_left {
        out.push_str(" dir=\"rtl\"");
    }
    let mut style = String::new();
    if let Some(align) = paragraph.align {
        _ = write!(style, "text-align:{};", side(align));
    }
    if paragraph.page_break {
        style.push_str("page-break-before:always;");
    }
    if !style.is_empty() {
        _ = write!(out, " style=\"{style}\"");
    }
    out.push('>');
    if paragraph.inlines.is_empty() {
        out.push_str("<br>");
    }
    for (index, inline) in paragraph.inlines.iter().enumerate() {
        match inline {
            Inline::Text(span) => {
                let is_last = index + 1 == paragraph.inlines.len();
                let text = if paragraph.kind == Kind::Code {
                    // A line break at the start or end of the element is not read.
                    let first = if index == 0 && span.text.starts_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    format!("{first}{}", escape(&span.text))
                } else {
                    spaced(&span.text, index == 0, is_last)
                };
                let link = span.link.as_deref();
                linked(out, link, &looked(&span.look, text));
            }
            Inline::Picture(picture) => {
                linked(out, picture.link.as_deref(), &image(picture));
            }
        }
    }
    let ends_in_break = matches!(
        paragraph.inlines.last(),
        Some(Inline::Text(span)) if span.text.ends_with('\n')
    );
    if ends_in_break {
        out.push_str("<br>");
    }
    _ = write!(out, "</{tag}>");
}

/// Text whose spaces, tabs, and line breaks stay when the HTML is read.
fn spaced(text: &str, is_first: bool, is_last: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = if is_first { '\n' } else { 'x' };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => out.push_str("<br>"),
            '\t' => out.push_str("<span style=\"white-space:pre\">\t</span>"),
            ' ' => {
                let is_kept = matches!(previous, ' ' | '\n')
                    || match chars.peek() {
                        Some(next) => *next == '\n',
                        None => is_last,
                    };
                out.push_str(if is_kept { "&nbsp;" } else { " " });
            }
            _ => out.push_str(&escape(c.encode_utf8(&mut [0; 4]))),
        }
        previous = c;
    }
    out
}

fn linked(out: &mut String, link: Option<&str>, inside: &str) {
    match link {
        Some(link) => _ = write!(out, "<a href=\"{}\">{inside}</a>", escape(link)),
        None => out.push_str(inside),
    }
}

fn looked(look: &Look, text: String) -> String {
    let mut style = String::new();
    if let Some(font) = &look.font {
        let name: String = font
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | ';' | '\\' | '<' | '>'))
            .collect();
        _ = write!(style, "font-family:'{name}';");
    }
    if let Some(size) = look.size {
        _ = write!(style, "font-size:{size}pt;");
    }
    if let Some(rgb) = look.color {
        _ = write!(style, "color:{};", color(rgb));
    }
    if let Some(rgb) = look.highlight {
        _ = write!(style, "background-color:{};", color(rgb));
    }
    let mut out = text;
    for (is_on, tag) in [
        (look.code, "code"),
        (look.superscript, "sup"),
        (look.subscript, "sub"),
        (look.strike, "s"),
        (look.underline, "u"),
        (look.italic, "i"),
        (look.bold, "b"),
    ] {
        if is_on {
            out = format!("<{tag}>{out}</{tag}>");
        }
    }
    if !style.is_empty() {
        out = format!("<span style=\"{style}\">{out}</span>");
    }
    out
}

fn image(picture: &Picture) -> String {
    let kind = match &picture.bytes[..] {
        [0xff, 0xd8, ..] => "jpeg",
        [b'G', b'I', b'F', ..] => "gif",
        _ => "png",
    };
    let mut out = format!(
        "<img src=\"data:image/{kind};base64,{}\"",
        data_encoding::BASE64.encode(&picture.bytes)
    );
    // Attributes count in pixels, of which there are 96 in an inch.
    for (name, points) in [("width", picture.width), ("height", picture.height)] {
        if let Some(points) = points {
            _ = write!(out, " {name}=\"{}\"", (points / 0.75).round());
        }
    }
    if !picture.alt.is_empty() {
        _ = write!(out, " alt=\"{}\"", escape(&picture.alt));
    }
    out.push('>');
    out
}

fn table(out: &mut String, table: &Table) {
    out.push_str("<table style=\"border-collapse:collapse\">");
    if !table.widths.is_empty() {
        out.push_str("<colgroup>");
        for width in &table.widths {
            _ = write!(out, "<col style=\"width:{width}pt\">");
        }
        out.push_str("</colgroup>");
    }
    for (index, row) in table.rows.iter().enumerate() {
        let is_header = index < table.header_rows;
        out.push_str(match index {
            0 if is_header => "<thead><tr>",
            0 => "<tbody><tr>",
            _ if index == table.header_rows => "</thead><tbody><tr>",
            _ => "<tr>",
        });
        for item in row {
            cell(out, item, table.has_borders);
        }
        out.push_str("</tr>");
    }
    let has_body = table.rows.len() > table.header_rows;
    out.push_str(if has_body { "</tbody>" } else { "</thead>" });
    out.push_str("</table>");
}

fn cell(out: &mut String, cell: &Cell, has_borders: bool) {
    out.push_str("<td");
    for (name, count) in [("colspan", cell.columns), ("rowspan", cell.rows)] {
        if count > 1 {
            _ = write!(out, " {name}=\"{count}\"");
        }
    }
    let mut style = String::from("padding:2pt 5pt;");
    if has_borders {
        style.push_str("border:1px solid #808080;");
    }
    if let Some(fill) = cell.fill {
        _ = write!(style, "background-color:{};", color(fill));
    }
    if let Some(align) = cell.align {
        _ = write!(style, "text-align:{};", side(align));
    }
    let vertical = match cell.vertical_align {
        Some(VerticalAlign::Top) => "vertical-align:top;",
        Some(VerticalAlign::Middle) => "vertical-align:middle;",
        Some(VerticalAlign::Bottom) => "vertical-align:bottom;",
        None => "",
    };
    _ = write!(out, " style=\"{style}{vertical}\">");
    blocks(out, &cell.blocks);
    out.push_str("</td>");
}
