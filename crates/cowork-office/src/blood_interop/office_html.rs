//! Fixtures for `blood/office_html`: what the reader makes of documents, and what is written of
//! that again. The documents are made up here.

use std::fmt::Write as _;

use super::expect_json;
use crate::html::{Block, Inline, Kind, Line, Rich, read, write};

/// A number with at most two decimals, as Blood reads and writes sizes as `f64`.
fn number(value: f32) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02x}{g:02x}{b:02x}")
}

fn line(line: &Option<Line>) -> String {
    line.map_or("-".into(), |l| {
        format!("{:?}{}#{}", l.kind, number(l.width), hex(l.color))
    })
}

/// All that is in the blocks, in a form that Blood can make too.
fn outline(out: &mut String, blocks: &[Block]) {
    for block in blocks {
        match block {
            Block::Rule => out.push_str("---\n"),
            Block::Table(table) => {
                let widths: Vec<String> = table.widths.iter().map(|w| number(*w)).collect();
                _ = writeln!(
                    out,
                    "table head={} borders={} widths={}",
                    table.header_rows,
                    table.has_borders,
                    widths.join(",")
                );
                for row in &table.rows {
                    out.push_str("row\n");
                    for cell in row {
                        _ = write!(out, "cell {}x{}", cell.columns, cell.rows);
                        if let Some(fill) = cell.fill {
                            _ = write!(out, " #{}", hex(fill));
                        }
                        if let Some(align) = cell.align {
                            _ = write!(out, " {align:?}");
                        }
                        if let Some(align) = cell.vertical_align {
                            _ = write!(out, " {align:?}");
                        }
                        if cell.lines.iter().any(Option::is_some) {
                            let lines: Vec<String> = cell.lines.iter().map(line).collect();
                            _ = write!(out, " {}", lines.join(","));
                        }
                        out.push('\n');
                        outline(out, &cell.blocks);
                        out.push_str("end cell\n");
                    }
                }
                out.push_str("end table\n");
            }
            Block::Paragraph(p) => {
                match p.kind {
                    Kind::Heading(level) => _ = write!(out, "Heading{level} "),
                    kind => _ = write!(out, "{kind:?} "),
                }
                if let Some(align) = p.align {
                    _ = write!(out, "{align:?} ");
                }
                if p.right_to_left {
                    out.push_str("rtl ");
                }
                if p.page_break {
                    out.push_str("page ");
                }
                if let Some(mark) = p.list {
                    let sign = match (mark.continues, mark.ordered) {
                        (true, true) => "+#",
                        (true, false) => "+*",
                        (false, true) => "#",
                        (false, false) => "*",
                    };
                    _ = write!(out, "{}{sign}{}", mark.list, mark.level);
                    if let Some(start) = mark.start {
                        _ = write!(out, "={start}");
                    }
                    out.push(' ');
                }
                for inline in &p.inlines {
                    let link = match inline {
                        Inline::Text(span) => {
                            let look = &span.look;
                            out.push('<');
                            for (is_on, mark) in [
                                (look.bold, 'b'),
                                (look.italic, 'i'),
                                (look.underline, 'u'),
                                (look.strike, 's'),
                                (look.superscript, '^'),
                                (look.subscript, '_'),
                                (look.code, 'c'),
                            ] {
                                if is_on {
                                    out.push(mark);
                                }
                            }
                            for (sign, rgb) in [('#', look.color), ('@', look.highlight)] {
                                if let Some(rgb) = rgb {
                                    _ = write!(out, "{sign}{}", hex(rgb));
                                }
                            }
                            if let Some(font) = &look.font {
                                _ = write!(out, ",{font}");
                            }
                            if let Some(size) = look.size {
                                _ = write!(out, ",{}", number(size));
                            }
                            let text = span.text.replace('\n', "\\n").replace('\t', "\\t");
                            _ = write!(out, ":{text}>");
                            &span.link
                        }
                        Inline::Picture(p) => {
                            let size = |s: Option<f32>| s.map_or("-".into(), number);
                            let (w, h) = (size(p.width), size(p.height));
                            _ = write!(out, "[{} {w}x{h} {}]", p.alt, p.bytes.len());
                            &p.link
                        }
                    };
                    if let Some(link) = link {
                        _ = write!(out, "({link})");
                    }
                }
                out.push('\n');
            }
        }
    }
}

/// Takes out text with nothing in it, which Blood doesn't keep.
fn drop_empty(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Paragraph(p) => p
                .inlines
                .retain(|i| !matches!(i, Inline::Text(span) if span.text.is_empty())),
            Block::Table(t) => {
                let cells = t.rows.iter_mut().flatten();
                cells.for_each(|cell| drop_empty(&mut cell.blocks));
            }
            Block::Rule => {}
        }
    }
}

fn read_clean(html: &str) -> Rich {
    // A line break of Windows after `<pre>` is a blank line in this crate, and not in Blood.
    let mut rich = read(&html.replace("\r\n", "\n"));
    drop_empty(&mut rich.blocks);
    rich
}

/// What a document is read as, in full.
fn description(rich: &Rich) -> String {
    let mut out = String::new();
    outline(&mut out, &rich.blocks);
    _ = write!(
        out,
        "{}\n{:?} {}",
        rich.text(),
        rich.left_out(),
        rich.has_content()
    );
    out
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// Like what programs write, with made-up content.
const DOCUMENTS: &[(&str, &str)] = &[
    (
        "web page",
        r##"<html><head><title>No</title><meta charset="utf-8"></head><body><!--StartFragment--><h1 style="color: rgb(0, 0, 0); font-family: -apple-system, 'Segoe UI', serif;">The   title</h1>
<p style="background-color: rgb(255, 255, 255); font-size: 16px">One <strong>two</strong><em> three</em>,
  <a href="https://example.com/?a=1&amp;b=2" style="color:blue;text-decoration:underline">a link</a> and <code>code</code>.<br>Next<br></p>
<div><div>Plain</div><div><br></div>loose text <a href="javascript:alert(1)">no link</a> <a href=" #part ">place</a></div>
<blockquote><p>Said<p align=right>by</blockquote><hr>
<pre>
fn a() {
	b &amp; c
}</pre><p style="text-align:center"><mark>x</mark><sup>2</sup><sub>3</sub><del>old</del><b> </b><br>y</p><!--EndFragment--></body></html>"##,
    ),
    (
        "lists",
        r#"<ul><li>a</li><li><p>b</p><p>more b</p><ol start="3"><li>c</li><li>d<ol><li>e</li></ol></li></ol></li><ul><li>f</li></ul></ul>
<ol><li value="7">g</li><li></li></ol><li>stray</li><ul style="list-style:none"><li style="list-style-type:none">no mark</ul><ol><li><table><tr><td><ul><li>in a cell</ul></table></ol>"#,
    ),
    (
        "documents on the web",
        r##"<b style="font-weight:normal;" id="docs-internal-guid-1"><h2 dir="ltr" style="line-height:1.38;"><span style="font-size:16pt;font-family:Arial,sans-serif;color:#000000;background-color:transparent;font-weight:400;">Plan</span></h2><p dir="ltr"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#cc0000;font-weight:700;text-decoration:underline;white-space:pre-wrap;">Red  text</span><a href="https://example.com" style="text-decoration:none;"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#1155cc;text-decoration:underline;">site</span></a></p><br /><ul style="margin-top:0;"><li dir="ltr" style="list-style-type:disc;" aria-level="1"><p dir="ltr" role="presentation"><span style="white-space:pre-wrap;">item</span></p></li></ul><div dir="ltr" align="left"><table style="border:none;"><colgroup><col width="100" /><col width="200" /></colgroup><tbody><tr style="height:0pt"><td style="border-left:solid #000000 1pt;border-top:2px dashed rgb(1, 2, 3);vertical-align:top;background-color:#fff2cc;"><p dir="ltr" style="text-align: right;"><span>1</span></p></td><td valign=MIDDLE><br /></td></tr></tbody></table></div></b>"##,
    ),
    (
        "word",
        r##"<html xmlns:o="urn:schemas-microsoft-com:office:office"><head><meta charset=utf-8><style>
<!--
 /* Style Definitions */
 p.MsoNormal, li.MsoNormal, div.MsoNormal
	{mso-style-unhide:no; margin:0in; font-size:12.0pt; font-family:"Aptos",sans-serif;}
 span.Strong1 {font-weight:bold;}
 @page WordSection1 {size:8.5in 11.0in;}
 /* List Definitions */
 @list l0 {mso-list-id:1;}
 @list l0:level1 {mso-level-number-format:bullet; mso-level-text:\F0B7;}
 @list l1:level2 {mso-level-number-format:alpha-lower;}
-->
</style></head><body lang=EN-US><!--StartFragment-->
<p class=MsoTitle>Report<o:p></o:p></p>
<p class=MsoNormal>Some <span class=Strong1>bold</span>
words<span style='mso-tab-count:1'>      </span>end<o:p></o:p></p>
<p class=MsoNormal><o:p>&nbsp;</o:p></p>
<p class=MsoListParagraph style='margin-left:.5in;mso-list:l0 level1 lfo1'><![if !supportLists]><span style='font-family:Symbol'><span style='mso-list:Ignore'>·<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><![endif]>First<o:p></o:p></p>
<p class=MsoListParagraph style='mso-list:l1 level1 lfo2'><span style='mso-list:Ignore'>4.<span>&nbsp; </span></span>Four</p>
<p class=MsoListParagraph style='mso-list:l1 level2 lfo2'><span style='mso-list:Ignore'>a.<span>&nbsp; </span></span>Inner</p>
<p class=MsoListParagraph style='mso-list:l1 level1 lfo2'><span style='mso-list:Ignore'>5.<span>&nbsp; </span></span>Five</p>
<p class=MsoListParagraph style='mso-list:l3 level3 lfo9'><span style='mso-list:Ignore'>2.1.3<span>&nbsp; </span></span>Deep</p>
<br clear=all style='page-break-before:always'>
<p class=MsoQuote><span style='background:yellow;mso-highlight:yellow'>High</span> <span style='display:none;mso-hide:all'>secret</span>light</p>
<table class=MsoTableGrid border=1 cellspacing=0><tr><td width=100 colspan=2 style='width:75.0pt;border:solid windowtext 1.0pt;background:#D9E2F3'><p class=MsoNormal align=center style='text-align:center'>Wide</p></td></tr><tr><td rowspan=2>a</td><td>b</td></tr><tr><td>c</td></tr></table>
<!--EndFragment--></body></html>"##,
    ),
    (
        "cells",
        r##"<html><head><style><!--table {mso-displayed-decimal-separator:"\.";} .xl65 {font-weight:700; color:white; background:#4472C4; text-align:center; border-bottom:1.0pt solid black;} td {font-size:11.0pt; font-family:Calibri, sans-serif; vertical-align:bottom;}--></style></head><body><table border=0 cellpadding=0 width=174><col width=87 span=2 style='width:65pt'><tr height=20><td class=xl65 width=87>Name</td><td class=xl65>Sum</td></tr><tr><td>a &amp; b</td><td align=right x:num>1,234.50</td></tr><tr height=0></tr></table></body></html>"##,
    ),
    ("rows alone", "<tr><td>1</td><td>2</td></tr><tr><td>3<td>4"),
    (
        "apple",
        r#"<style type="text/css">p.p1 {margin: 0.0px 0.0px 0.0px 0.0px; font: 12.0px Helvetica} span.s1 {font: bold 14.0px 'Helvetica Neue'} span.s2 {font-size: 11.3px}</style>
<p class="p1">Two<span class="Apple-converted-space">&nbsp; </span><span class="s1">spaces</span><span class=s2>odd</span></p>"#,
    ),
    (
        "tables in tables",
        "<table><caption>Sizes</caption><thead><tr><th width=50>A<th style='width:2in'>B</thead><tbody><tr><th>x<td><table bgcolor=#FFFFFF><tr bgcolor=gold><td>in</table>after</tbody></table>end",
    ),
    (
        "old tags",
        "<center><font size=5 color=#336699 face='Georgia;x, serif'>Old</font> <tt>t</tt></center><p dir=rtl align=justify>&#1513;&shy;&euro; <u style='text-decoration:none'>no</u> <span style='font-size:smaller;color:RGB(10%,20%,30%)'>small<sup style='font-size:50%'>1</sup></span><dl><dt>a<dd>b</dl>",
    ),
];

#[test]
fn documents() {
    let picture = format!(
        r#"<p>a<img src="data:image/png;base64,{PNG}" width=40 height="20px" alt="A &quot;dot&quot;"> <a href="mailto:a@example.com"><img src="DATA:image/gif;BASE64,R0lG
ODdh"></a><img src="https://example.com/track.png"><img src="data:image/svg+xml;base64,PHN2Zz4="><img src="file:///etc/passwd"> b</p>"#
    );
    let all = DOCUMENTS.iter().copied().chain([("pictures", &*picture)]);
    let made: Vec<_> = all
        .map(|(name, html)| {
            let rich = read_clean(html);
            let written = write(&rich);
            serde_json::json!({
                "name": name,
                "html": html,
                "read": description(&rich),
                "again": description(&read_clean(&written)),
                "written": written,
            })
        })
        .collect();
    expect_json("office_html", "documents.json", &made);
}

/// FNV-1a over the texts with 0xFF after each, which the Blood test has too.
fn hash(texts: &[String]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for text in texts {
        for byte in text.bytes().chain([0xff]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// Pieces that random documents are made of.
const PARTS: &[&str] = &[
    "<p>",
    "</p>",
    "<div>",
    "</div>",
    "<b>",
    "</b>",
    "<span style='",
    "font:12px a",
    "'>",
    "</span>",
    "<ul>",
    "</ul>",
    "<ol start=-5>",
    "</ol>",
    "<li>",
    "<li value=99999999999999999999>",
    "</li>",
    "<table>",
    "</table>",
    "<tr>",
    "</tr>",
    "<td colspan=0 rowspan=9999>",
    "<td>",
    "</td>",
    "<th>",
    "<thead>",
    "</thead>",
    "<col span=600 width=5>",
    "<br>",
    "</br>",
    "<hr>",
    "<pre>",
    "</pre>",
    "<style>",
    "</style>",
    ".a{",
    "}",
    "@list l0:level1",
    "/*",
    "*/",
    "<p style='mso-list:l0 level1 lfo1'>",
    "<span style='mso-list:Ignore'>",
    "1.",
    "(a)",
    "·",
    "&nbsp;",
    "&#x110000;",
    "&#0;",
    "&lt",
    "&",
    "<",
    ">",
    "\"",
    "'",
    "=",
    " ",
    "\n",
    "\t",
    "text",
    "é",
    "😀",
    "\0",
    "<!--",
    "-->",
    "<![if x]>",
    "<img src='data:image/png;base64,iVBORw0KGgo='>",
    "<img src=data:,>",
    "<a href='#x'>",
    "</a>",
    "<h1>",
    "</h6>",
    "<sup>",
    "<font size=9 color=#éé face=';'>",
    "<script>",
    "</script>",
    "<p dir=rtl align=justify>",
    "style=\"color:#ééé;width:1e40em;font-size:-1px\"",
    "class='a b'",
    "<td class='a b' width=33>",
    "<span class=Apple-converted-space>",
    "\u{85}",
    "\r\n",
    "&nbsp;&nbsp;",
    "<body bgcolor=red>",
    "<o:p>",
    "</o:p>",
    "<tbody>",
    "<caption>",
    "<blockquote>",
    "<x ",
    "/>",
];

/// Names and values that random styles are made of. A value can be of another name.
const NAMES: &[&str] = &[
    "font-weight",
    "font-style",
    "text-decoration",
    "vertical-align",
    "color",
    "background",
    "font-family",
    "font-size",
    "font",
    "text-align",
    "display",
    "white-space",
    "width",
    "height",
    "list-style",
    "mso-list",
    "direction",
    "page-break-before",
    "border",
    "border-top",
    "border-left",
    "border-style",
    "MSO-HIGHLIGHT",
    "visibility",
    "text-underline",
];
const VALUES: &[&str] = &[
    "bold",
    "700",
    "599.5",
    "1e3",
    "inf",
    "nan",
    "+600",
    "normal",
    "italic",
    "underline line-through",
    "super",
    "sub",
    "top",
    "middle",
    "baseline",
    "red",
    "#1af",
    "#12345678",
    "#12",
    "rgb(1,2,3)",
    "rgb(50% 300 -1 / 0%)",
    "rgba(12.5,.5,254.5,1)",
    "rgb(1,2",
    "transparent",
    "url(x) teal",
    "Arial, serif",
    "'A;B', x",
    "\"-apple-x\",.Hidden",
    "ui-x, <a>, (b)",
    "12pt",
    "13.3px",
    "1.5em",
    "80%",
    "larger",
    "x-small",
    "1in",
    "2.54cm",
    "3pc",
    "5q",
    "1.2.3pt",
    "0",
    "-4pt",
    "1e5pt",
    "bold 12pt/1.2 Georgia",
    "italic 600 9.75px 'B C'",
    "12pt",
    "small Arial",
    "center",
    "start",
    "JUSTIFY",
    "none",
    "pre-wrap",
    "hidden",
    "l0 level1 lfo1",
    "l1 level12",
    "ignore",
    "l2 levelx",
    "rtl",
    "always",
    "1px solid rgb(9, 8, 7)",
    "thick double",
    "0px dotted",
    "hairline 2pt green",
    "dashed windowtext 1.0pt",
    "medium none",
    "50 % ",
    "\u{a0}12pt\u{a0}",
    "2pt !important",
];
const TAGS: &[&str] = &[
    "p", "span", "td", "li", "div", "b", "u", "s", "a", "sup", "h3", "x",
];

struct Random(u64);

impl Random {
    fn next(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % count as u64) as usize
    }

    fn of(&mut self, all: &[&'static str]) -> &'static str {
        all[self.next(all.len())]
    }

    fn rules(&mut self) -> String {
        let count = 1 + self.next(4);
        let rules = (0..count).map(|_| format!("{}:{};", self.of(NAMES), self.of(VALUES)));
        rules.collect()
    }

    /// A document with styles at every element, some from a sheet.
    fn styled(&mut self) -> String {
        let mut html = String::from("<style>");
        for selector in ["p", ".k", "td.k", "SPAN.k, b", "div p"] {
            _ = write!(html, "{selector}{{{}}}", self.rules());
        }
        html.push_str("</style>");
        for _ in 0..2 + self.next(8) {
            let tag = self.of(TAGS);
            let class = if self.next(3) == 0 {
                " class='j k'"
            } else {
                ""
            };
            let rules = self.rules().replace('\'', "&#39;");
            _ = write!(html, "<{tag}{class} style='{rules}'>x y");
            if self.next(2) == 0 {
                _ = write!(html, "</{tag}> z");
            }
        }
        html
    }
}

/// Hashes for each hundred random documents.
#[test]
fn random_documents() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut made = serde_json::Map::new();
    for name in ["parts", "styles"] {
        let rows: Vec<_> = (0..40)
            .map(|_| {
                let mut texts = Vec::new();
                for _ in 0..100 {
                    let html = if name == "styles" {
                        random.styled()
                    } else {
                        let count = 1 + random.next(60);
                        (0..count).map(|_| random.of(PARTS)).collect()
                    };
                    let rich = read_clean(&html);
                    texts.extend([description(&rich), write(&rich), html]);
                }
                hash(&texts)
            })
            .collect();
        made.insert(name.into(), rows.into());
    }
    let made =
        serde_json::json!({ "parts": PARTS, "names": NAMES, "values": VALUES, "hashes": made });
    expect_json("office_html", "random.json", &made);
}
