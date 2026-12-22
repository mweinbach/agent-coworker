//! Parse a paragraph once and edit its existing runs. Keep namespace prefixes,
//! hyperlinks, bookmarks, pictures and unknown sibling XML intact.
use std::ops::Range;
use std::time::Duration;

use quick_xml::escape::escape;
use roxmltree::Node;
use similar::TextDiff;

use super::{
    MAX_OOXML_TEXT_CHARS, OfficeBlock, OfficeChange, OfficeRange, OfficeRect, child, source, tag,
};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Marks {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
}

impl Marks {
    fn read(attrs: Node<'_, '_>, word: bool) -> Self {
        let flag = |name| {
            if word {
                let prop = child(attrs, name)?;
                Some(!matches!(val(prop), Some("0" | "false" | "off" | "none")))
            } else {
                attrs
                    .attribute(name)
                    .map(|v| !matches!(v, "0" | "false" | "none" | "off"))
            }
        };
        Self {
            bold: flag("b"),
            italic: flag("i"),
            underline: flag("u"),
        }
    }

    fn with(self, more: Self) -> Self {
        Self {
            bold: more.bold.or(self.bold),
            italic: more.italic.or(self.italic),
            underline: more.underline.or(self.underline),
        }
    }

    fn override_at(self, range: &OfficeRange) -> Self {
        self.with(Self {
            bold: range.bold,
            italic: range.italic,
            underline: range.underline,
        })
    }
}

fn val<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == "val")
        .map(|a| a.value())
}

fn prefix(n: Node<'_, '_>) -> String {
    n.tag_name()
        .namespace()
        .and_then(|ns| n.lookup_prefix(ns))
        .map(|prefix| format!("{prefix}:"))
        .unwrap_or_default()
}

fn attr_for_word(n: Node<'_, '_>, name: &str, value: &str) -> String {
    let p = prefix(n);
    if p.is_empty()
        && let Some(ns) = n.tag_name().namespace()
    {
        return format!(r#"xmlns:w="{}" w:{name}="{value}""#, escape(ns));
    }
    format!(r#"{p}{name}="{value}""#)
}

// Split XML at element boundaries. Quoted attributes may themselves contain '>'.
fn start_tag<'s>(n: Node<'_, 's>) -> &'s str {
    let xml = source(n);
    let mut quote = None;
    for (i, b) in xml.bytes().enumerate() {
        match quote {
            Some(q) if q == b => quote = None,
            None if matches!(b, b'\'' | b'"') => quote = Some(b),
            None if b == b'>' => return &xml[..i + 1],
            _ => {}
        }
    }
    unreachable!("only parsed XML elements are visited")
}

fn open_tag(n: Node<'_, '_>) -> String {
    let start = start_tag(n);
    match start.strip_suffix("/>") {
        Some(s) => format!("{s}>"),
        None => start.to_string(),
    }
}

fn end_tag(n: Node<'_, '_>) -> String {
    let name = source(n)[1..]
        .split([' ', '\t', '\r', '\n', '/', '>'])
        .next()
        .unwrap_or_default();
    format!("</{name}>")
}

/// Insert into a container without disturbing its unknown children. Office
/// requires certain elements (e.g. sectPr and extLst) to stay at the end.
pub(super) fn insert_before_tail(parent: Node<'_, '_>, tail: &str, fragment: &str) -> String {
    let xml = parent.document().input_text();
    if source(parent).ends_with("/>") {
        return format!(
            "{}{}{}{}{}",
            &xml[..parent.range().start],
            open_tag(parent),
            fragment,
            end_tag(parent),
            &xml[parent.range().end..]
        );
    }
    let offset = child(parent, tail)
        .map(|n| n.range().start)
        .unwrap_or_else(|| {
            parent.range().start + source(parent).rfind("</").expect("parsed element")
        });
    format!("{}{fragment}{}", &xml[..offset], &xml[offset..])
}

pub(super) fn with_blank_paragraph(body: Node<'_, '_>) -> String {
    insert_before_tail(body, "sectPr", &format!("<{}p/>", prefix(body)))
}

fn bounded_push(output: &mut String, value: &str) -> Result<(), String> {
    if output.len() + value.len() > MAX_OOXML_TEXT_CHARS {
        return Err("The updated Office text is too large.".into());
    }
    output.push_str(value);
    Ok(())
}

// Preserve non-formatting properties and XML untouched. New Word run properties
// are placed in schema order, ahead of later siblings such as color or size.
fn word_properties(
    n: Node<'_, '_>,
    props: Option<Node<'_, '_>>,
    marks: Marks,
    style: Option<&str>,
) -> String {
    let p = prefix(n);
    let mut replacements = vec![];
    let mut set = |name: &str, value: &str| {
        replacements.push((
            name.to_owned(),
            format!("<{p}{name} {}/>", attr_for_word(n, "val", value)),
        ));
    };
    let tag_name = if let Some(style) = style {
        set("pStyle", style);
        "pPr"
    } else {
        if let Some(v) = marks.bold {
            set("b", if v { "1" } else { "0" });
        }
        if let Some(v) = marks.italic {
            set("i", if v { "1" } else { "0" });
        }
        if let Some(v) = marks.underline {
            set("u", if v { "single" } else { "none" });
        }
        "rPr"
    };
    if replacements.is_empty() {
        return props.map(source).unwrap_or_default().to_string();
    }
    let mut result = props
        .map(open_tag)
        .unwrap_or_else(|| format!("<{p}{tag_name}>"));
    let rank = |s: &str| match s {
        "pStyle" => 0,
        "rStyle" | "rFonts" => 1,
        "b" => 2,
        "bCs" => 3,
        "i" => 4,
        "iCs" | "caps" | "smallCaps" | "strike" | "dstrike" | "outline" | "shadow" | "emboss"
        | "imprint" | "noProof" | "snapToGrid" | "vanish" | "webHidden" | "color" | "spacing"
        | "w" | "kern" | "position" | "sz" | "szCs" | "highlight" => 5,
        "u" => 6,
        _ => 7,
    };
    let mut next = 0;
    if let Some(props) = props {
        for item in props.children() {
            if item.is_element() {
                while next < replacements.len() && rank(&replacements[next].0) <= rank(tag(item)) {
                    result.push_str(&replacements[next].1);
                    next += 1;
                }
                if replacements.iter().any(|(name, _)| name == tag(item)) {
                    continue;
                }
            }
            result.push_str(source(item));
        }
    }
    for (_, xml) in &replacements[next..] {
        result.push_str(xml);
    }
    if let Some(n) = props {
        result.push_str(&end_tag(n));
    } else {
        result.push_str(&format!("</{p}{tag_name}>"));
    }
    result
}

fn slide_properties(n: Node<'_, '_>, props: Option<Node<'_, '_>>, marks: Marks) -> String {
    if marks == Marks::default() {
        return props.map(source).unwrap_or_default().to_string();
    }
    let attrs = [
        ("b", marks.bold.map(|v| if v { "1" } else { "0" })),
        ("i", marks.italic.map(|v| if v { "1" } else { "0" })),
        ("u", marks.underline.map(|v| if v { "sng" } else { "none" })),
    ];
    let mut output = String::new();
    let original = props.map(source).unwrap_or("");
    if let Some(n) = props {
        let mut i = 0;
        for attr in n.attributes().filter(|a| {
            a.namespace().is_none() && attrs.iter().any(|(key, v)| *key == a.name() && v.is_some())
        }) {
            let pos = attr.range();
            output.push_str(&original[i..pos.start - n.range().start]);
            i = pos.end - n.range().start;
        }
        let start = start_tag(n);
        let last = start.len() - if start.ends_with("/>") { 2 } else { 1 };
        output.push_str(&original[i..last]);
        for (k, v) in attrs {
            if let Some(v) = v {
                output.push_str(&format!(r#" {k}="{v}""#));
            }
        }
        output.push_str(&original[last..]);
    } else {
        output.push_str(&format!("<{}rPr", prefix(n)));
        for (k, v) in attrs {
            if let Some(v) = v {
                output.push_str(&format!(r#" {k}="{v}""#));
            }
        }
        output.push_str("/>");
    }
    output
}

struct Run<'a, 's> {
    node: Option<Node<'a, 's>>,
    bytes: Range<usize>,
    marks: Marks,
}

pub(super) struct Paragraph<'a, 's> {
    node: Node<'a, 's>,
    word: bool,
    runs: Vec<Run<'a, 's>>,
    text: String,
}

impl<'a, 's> Paragraph<'a, 's> {
    pub(super) fn parse(node: Node<'a, 's>, word: bool) -> Option<Self> {
        let mut text = String::new();
        let mut runs = vec![];
        let ppr = child(node, "pPr");
        let base = ppr
            .and_then(|p| child(p, if word { "rPr" } else { "defRPr" }))
            .map(|n| Marks::read(n, word))
            .unwrap_or_default();
        for n in node.descendants().skip(1).filter(Node::is_element) {
            // Do not rewrite dynamic fields, tracked changes, protected controls
            // or nested text boxes as if they were plain paragraph runs.
            if matches!(
                tag(n),
                "fld"
                    | "fldSimple"
                    | "fldChar"
                    | "instrText"
                    | "ins"
                    | "del"
                    | "moveFrom"
                    | "moveTo"
                    | "sdt"
                    | "p"
            ) {
                return None;
            }
            if tag(n) != "r" && (word || tag(n) != "br") {
                continue;
            }
            if n.tag_name().namespace() != node.tag_name().namespace() {
                continue;
            }
            let start = text.len();
            let mut has_text = false;
            let mut complex = false;
            if tag(n) == "br" {
                text.push('\n');
                has_text = true;
            }
            for item in n.children().filter(Node::is_element) {
                match tag(item) {
                    "rPr" => continue,
                    "t" => text.push_str(item.text().unwrap_or_default()),
                    "tab" if word => text.push('\t'),
                    "cr" if word => text.push('\n'),
                    "br" if word
                        && !item
                            .attributes()
                            .any(|a| a.name() == "type" && a.value() != "textWrapping") =>
                    {
                        text.push('\n')
                    }
                    _ => {
                        complex = true;
                        continue;
                    }
                }
                has_text = true;
            }
            if !has_text {
                continue;
            }
            if complex
                || !n
                    .parent_element()
                    .is_some_and(|p| p == node || tag(p) == "hyperlink")
            {
                return None;
            }
            let inherited = if !word && tag(n) == "br" {
                runs.last().map(|r: &Run<'_, '_>| r.marks).unwrap_or(base)
            } else {
                base
            };
            let marks = child(n, "rPr")
                .map(|n| inherited.with(Marks::read(n, word)))
                .unwrap_or(inherited);
            runs.push(Run {
                node: Some(n),
                bytes: start..text.len(),
                marks,
            });
        }
        if runs.is_empty() {
            runs.push(Run {
                node: None,
                bytes: 0..0,
                marks: base,
            });
        }
        Some(Self {
            node,
            word,
            runs,
            text,
        })
    }

    pub(super) fn describe(
        self,
        id: String,
        page: usize,
        label: String,
        rect: Option<OfficeRect>,
    ) -> OfficeBlock {
        let base = self
            .runs
            .iter()
            .find(|r| !r.bytes.is_empty())
            .unwrap_or(&self.runs[0])
            .marks;
        let mut out = OfficeBlock {
            id,
            page,
            label,
            rect,
            text: self.text,
            style: self.word.then(|| {
                child(self.node, "pPr")
                    .and_then(|n| child(n, "pStyle"))
                    .and_then(val)
                    .unwrap_or("Normal")
                    .to_string()
            }),
            bold: base.bold.unwrap_or_default(),
            italic: base.italic.unwrap_or_default(),
            underline: base.underline.unwrap_or_default(),
            ranges: vec![],
        };
        for run in self.runs.into_iter().filter(|r| !r.bytes.is_empty()) {
            let diff = |flag: Option<bool>, default: bool| {
                let value = flag.unwrap_or_default();
                (value != default).then_some(value)
            };
            let r = OfficeRange {
                start: run.bytes.start,
                end: run.bytes.end,
                bold: diff(run.marks.bold, out.bold),
                italic: diff(run.marks.italic, out.italic),
                underline: diff(run.marks.underline, out.underline),
            };
            if r.bold.is_none() && r.italic.is_none() && r.underline.is_none() {
                continue;
            }
            if let Some(prev) = out.ranges.last_mut()
                && prev.end == r.start
                && prev.bold == r.bold
                && prev.italic == r.italic
                && prev.underline == r.underline
            {
                prev.end = r.end;
            } else {
                out.ranges.push(r);
            }
        }
        out
    }

    pub(super) fn rewrite(&self, change: &OfficeChange) -> Result<String, String> {
        let text = change.text.as_deref().unwrap_or(&self.text);
        validate(change, self.word, text)?;
        let spans = self.redistribute(text);
        let node = self.node;
        let xml = node.document().input_text();
        let mut result = open_tag(node);
        let mut pos = node.range().start + start_tag(node).len();
        let props = child(node, "pPr");
        let ppr = if let Some(style) = change.style.as_deref() {
            let updated = word_properties(node, props, Marks::default(), Some(style));
            if let Some(old) = props {
                result.push_str(&xml[pos..old.range().start]);
                pos = old.range().end;
            }
            result.push_str(&updated);
            updated
        } else {
            props.map(source).unwrap_or_default().to_owned()
        };
        let paragraph_break = if self.word && !props.is_some_and(|p| child(p, "sectPr").is_some()) {
            format!("{}<{}p>{ppr}", end_tag(node), prefix(node))
        } else {
            String::new()
        };
        let end = if source(node).ends_with("/>") {
            node.range().end
        } else {
            node.range().start
                + source(node)
                    .rfind("</")
                    .ok_or("Invalid Office paragraph.")?
        };
        for (run, span) in self.runs.iter().zip(spans) {
            let (start, stop) = if let Some(r) = run.node {
                (r.range().start, r.range().end)
            } else {
                let insert = child(node, "endParaRPr")
                    .map(|n| n.range().start)
                    .unwrap_or(end);
                (insert, insert)
            };
            bounded_push(
                &mut result,
                xml.get(pos..start)
                    .ok_or("Invalid run order in Office paragraph.")?,
            )?;
            pos = stop;
            let mut cursor = span.start;
            let marks = Marks {
                bold: change.bold,
                italic: change.italic,
                underline: change.underline,
            };
            let mut i = change.ranges.partition_point(|r| r.end <= cursor);
            if marks == Marks::default()
                && self.text[run.bytes.clone()] == text[span.clone()]
                && change.ranges.get(i).is_none_or(|r| r.start >= span.end)
            {
                if let Some(n) = run.node {
                    bounded_push(&mut result, source(n))?;
                }
                continue;
            }
            // Reformatting existing soft line breaks must not split a Word
            // paragraph into separate numbered items or headings. Only newly
            // introduced line breaks request paragraph-level structure.
            let context = run.node.unwrap_or(node);
            let new_para = if self.word
                && (context == node || context.parent_element() == Some(node))
                && text[span.clone()].matches('\n').count()
                    > self.text[run.bytes.clone()].matches('\n').count()
            {
                paragraph_break.as_str()
            } else {
                ""
            };
            loop {
                let (finish, style) = match change.ranges.get(i) {
                    Some(r) if r.start <= cursor => {
                        i += 1;
                        (r.end.min(span.end), marks.override_at(r))
                    }
                    Some(r) => (r.start.min(span.end), marks),
                    None => (span.end, marks),
                };
                write_run(
                    &mut result,
                    context,
                    self.word,
                    style,
                    &text[cursor..finish],
                    new_para,
                )?;
                if finish >= span.end {
                    break;
                }
                cursor = finish;
            }
        }
        bounded_push(
            &mut result,
            xml.get(pos..end).ok_or("Invalid paragraph end.")?,
        )?;
        result.push_str(&end_tag(node));
        Ok(result)
    }

    // Map old run boundaries through the text diff. Equal spans stay with their
    // original link/style, and insertions adopt the adjacent run's formatting.
    fn redistribute(&self, text: &str) -> Vec<Range<usize>> {
        if self.text == text {
            return self.runs.iter().map(|r| r.bytes.clone()).collect();
        }
        if self.runs.len() == 1 {
            return std::iter::once(0..text.len()).collect();
        }
        let mut boundaries = Vec::with_capacity(self.runs.len());
        let (old_len, new_len) = (self.text.chars().count(), text.chars().count());
        let mut old = 0usize;
        for run in &self.runs {
            old += self.text[run.bytes.clone()].chars().count();
            boundaries.push(old);
        }
        if old_len + new_len <= 65_536 {
            let diff = TextDiff::configure()
                .timeout(Duration::from_millis(12))
                .diff_chars(self.text.as_str(), text);
            let mut ops = diff.ops().iter().peekable();
            for boundary in &mut boundaries {
                while ops.peek().is_some_and(|op| op.old_range().end <= *boundary) {
                    ops.next();
                }
                *boundary = if let Some(op) = ops.peek() {
                    let (from, to) = (op.old_range(), op.new_range());
                    to.start + (*boundary - from.start) * to.len() / from.len()
                } else {
                    new_len
                };
            }
        } else {
            // Avoid materializing millions of single-character diff tokens.
            let prefix = self
                .text
                .chars()
                .zip(text.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = self
                .text
                .chars()
                .rev()
                .zip(text.chars().rev())
                .take(old_len.min(new_len) - prefix)
                .take_while(|(a, b)| a == b)
                .count();
            for b in &mut boundaries {
                if *b >= old_len - suffix {
                    *b = new_len - (old_len - *b);
                } else if *b > prefix {
                    *b = prefix
                        + ((*b - prefix) as u64 * (new_len - suffix - prefix) as u64
                            / (old_len - suffix - prefix) as u64)
                            as usize;
                }
            }
        }
        let mut iter = text.char_indices().enumerate().peekable();
        let mut start = 0;
        boundaries
            .into_iter()
            .map(|end| {
                while iter.peek().is_some_and(|(idx, _)| *idx < end) {
                    iter.next();
                }
                let stop = iter
                    .peek()
                    .map(|(_, (byte, _))| *byte)
                    .unwrap_or(text.len());
                let span = start..stop;
                start = stop;
                span
            })
            .collect()
    }
}

fn validate(change: &OfficeChange, word: bool, text: &str) -> Result<(), String> {
    if text.chars().any(
        |ch| matches!(ch,'\0'..='\u{8}'|'\u{b}'..='\u{c}'|'\u{e}'..='\u{1f}'|'\u{fffe}'|'\u{ffff}'),
    ) {
        return Err("Text contains a character that Office XML cannot store.".into());
    }
    if let Some(style) = change.style.as_deref()
        && (!word || !matches!(style, "Normal" | "Title" | "Heading1" | "Heading2"))
    {
        return Err("Unsupported paragraph style.".into());
    }
    let mut end = 0;
    for r in &change.ranges {
        if r.start < end
            || r.start >= r.end
            || text.get(r.start..r.end).is_none()
            || (r.bold.is_none() && r.italic.is_none() && r.underline.is_none())
        {
            return Err("Invalid or overlapping text formatting range.".into());
        }
        end = r.end;
    }
    Ok(())
}

fn write_run(
    result: &mut String,
    context: Node<'_, '_>,
    word: bool,
    marks: Marks,
    text: &str,
    para_break: &str,
) -> Result<(), String> {
    let p = prefix(context);
    let existing = child(context, "rPr");
    let props = if word {
        word_properties(context, existing, marks, None)
    } else {
        slide_properties(context, existing, marks)
    };
    let (start, end) = if tag(context) == "r" {
        (open_tag(context), end_tag(context))
    } else {
        (format!("<{p}r>"), format!("</{p}r>"))
    };
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            if word && !para_break.is_empty() {
                bounded_push(result, para_break)?;
            } else if word {
                bounded_push(result, &format!("{start}{props}<{p}br/>{end}"))?;
            } else {
                bounded_push(result, &format!("<{p}br/>"))?;
            }
        }
        if line.is_empty() && !text.is_empty() && para_break.is_empty() {
            continue;
        }
        bounded_push(result, &start)?;
        bounded_push(result, &props)?;
        if word {
            for (j, token) in line.split('\t').enumerate() {
                if j > 0 {
                    bounded_push(result, &format!("<{p}tab/>"))?;
                }
                bounded_push(
                    result,
                    &format!(r#"<{p}t xml:space="preserve">{}</{p}t>"#, escape(token)),
                )?;
            }
        } else {
            bounded_push(result, &format!("<{p}t>{}</{p}t>", escape(line)))?;
        }
        bounded_push(result, &end)?;
    }
    Ok(())
}
