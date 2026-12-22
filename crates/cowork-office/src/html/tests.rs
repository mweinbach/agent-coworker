use super::*;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// A short form of the content, to compare with.
fn outline(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block {
            Block::Rule => out.push_str("---\n"),
            Block::Table(table) => {
                out.push_str(&format!(
                    "table head={} borders={} widths={:?}\n",
                    table.header_rows, table.has_borders, table.widths
                ));
                for row in &table.rows {
                    for cell in row {
                        let fill = cell.fill.map_or(String::new(), |[r, g, b]| {
                            format!(" #{r:02x}{g:02x}{b:02x}")
                        });
                        let align = cell.align.map_or(String::new(), |a| format!(" {a:?}"));
                        let inside = outline(&cell.blocks).trim_end().replace('\n', " / ");
                        out.push_str(&format!(
                            "|{}x{}{fill}{align}: {inside}",
                            cell.columns, cell.rows
                        ));
                    }
                    out.push_str("|\n");
                }
            }
            Block::Paragraph(p) => {
                match p.kind {
                    Kind::Body => {}
                    kind => out.push_str(&format!("{kind:?} ")),
                }
                if let Some(align) = p.align {
                    out.push_str(&format!("{align:?} "));
                }
                if p.page_break {
                    out.push_str("page ");
                }
                if let Some(mark) = p.list {
                    let sign = match (mark.continues, mark.ordered) {
                        (true, _) => "+",
                        (_, true) => "#",
                        (_, false) => "*",
                    };
                    let start = mark.start.map_or(String::new(), |n| format!("={n}"));
                    out.push_str(&format!("{}{sign}{}{start} ", mark.list, mark.level));
                }
                for inline in &p.inlines {
                    match inline {
                        Inline::Text(span) => {
                            let look = &span.look;
                            let mut marks = String::new();
                            for (is_on, mark) in [
                                (look.bold, "b"),
                                (look.italic, "i"),
                                (look.underline, "u"),
                                (look.strike, "s"),
                                (look.superscript, "^"),
                                (look.subscript, "_"),
                                (look.code, "c"),
                            ] {
                                if is_on {
                                    marks.push_str(mark);
                                }
                            }
                            for (sign, rgb) in [("#", look.color), ("@", look.highlight)] {
                                if let Some([r, g, b]) = rgb {
                                    marks.push_str(&format!("{sign}{r:02x}{g:02x}{b:02x}"));
                                }
                            }
                            if let Some(font) = &look.font {
                                marks.push_str(&format!(",{font}"));
                            }
                            if let Some(size) = look.size {
                                marks.push_str(&format!(",{size}"));
                            }
                            if let Some(link) = &span.link {
                                marks.push_str(&format!(">{link}"));
                            }
                            let text = span.text.replace('\n', "\\n").replace('\t', "\\t");
                            if marks.is_empty() {
                                out.push_str(&text);
                            } else {
                                out.push_str(&format!("<{marks}:{text}>"));
                            }
                        }
                        Inline::Picture(p) => {
                            out.push_str(&format!("[{} {:?}x{:?}]", p.alt, p.width, p.height))
                        }
                    }
                }
                out.push('\n');
            }
        }
    }
    out
}

#[track_caller]
fn check(html: &str, expected: &str) {
    let rich = read(html);
    let expected: Vec<&str> = expected.trim().lines().map(str::trim).collect();
    let found = outline(&rich.blocks);
    let found: Vec<&str> = found.trim().lines().map(str::trim).collect();
    assert_eq!(found.join("\n"), expected.join("\n"));
    // What is written is read as the same.
    let again = write(&rich);
    assert_eq!(
        outline(&read(&again).blocks),
        outline(&rich.blocks),
        "{again}"
    );
}

#[test]
fn a_web_page_keeps_its_structure() {
    check(
        r##"<html><body><!--StartFragment--><h1 style="color: rgb(0, 0, 0); font-family: -apple-system, 'Segoe UI', serif;">The   title</h1>
        <p style="background-color: rgb(255, 255, 255); font-size: 16px">One <strong>two</strong><em> three</em>,
          <a href="https://example.com/?a=1&amp;b=2" style="color:blue;text-decoration:underline">a link</a> and <code>code</code>.<br>Next<br></p>
        <div><div>Plain</div><div><br></div>loose text <a href="javascript:alert(1)">no link</a></div>
        <blockquote><p>Said</p></blockquote><hr>
        <pre>
fn a() {
    b
}</pre><p style="text-align:center"><mark>x</mark><sup>2</sup><sub>3</sub><del>old</del></p><!--EndFragment--></body></html>"##,
        r#"
        Heading(1) <,Segoe UI:The title>
        <,12:One ><b,12:two><i,12: three><,12:, ><,12>https://example.com/?a=1&b=2:a link><,12: and ><c,12:code><,12:.\nNext>
        Plain

        loose text no link
        Quote Said
        ---
        Code fn a() {\n    b\n}
        Center <@ffff00:x><^:2><_:3><s:old>"#,
    );
}

#[test]
fn lists_nest_and_count() {
    check(
        r#"<ul><li>a</li><li><p>b</p><p>more b</p><ol start="3"><li>c</li><li>d<ol><li>e</li></ol></li></ol></li><ul><li>f</li></ul></ul>
        <ol><li value="7">g</li><li></li></ol>"#,
        "
        1*0 a
        1*0 b
        1+0 more b
        2#1=3 c
        2#1 d
        2#2 e
        1*1 f
        3#0=7 g
        3#0",
    );
    // Items without their list are one list.
    let stray = outline(&read("<li>a</li><li>b</li>").blocks);
    assert_eq!(stray, "0*0 a\n0*0 b\n");
}

#[test]
fn google_docs_text_is_read() {
    check(
        r##"<b style="font-weight:normal;" id="docs-internal-guid-1"><h2 dir="ltr" style="line-height:1.38;"><span style="font-size:16pt;font-family:Arial,sans-serif;color:#000000;background-color:transparent;font-weight:400;">Plan</span></h2><p dir="ltr"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#cc0000;font-weight:700;text-decoration:underline;white-space:pre-wrap;">Red  text</span><a href="https://example.com" style="text-decoration:none;"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#1155cc;text-decoration:underline;">site</span></a></p><br /><ul style="margin-top:0;"><li dir="ltr" style="list-style-type:disc;" aria-level="1"><p dir="ltr" role="presentation"><span style="white-space:pre-wrap;">item</span></p></li></ul><div dir="ltr" align="left"><table style="border:none;"><colgroup><col width="100" /><col width="200" /></colgroup><tbody><tr style="height:0pt"><td style="border-left:solid #000000 1pt;vertical-align:top;background-color:#fff2cc;"><p dir="ltr" style="text-align: right;"><span>1</span></p></td><td><br /></td></tr></tbody></table></div></b>"##,
        "
        Heading(2) <,Arial,16:Plan>
        <bu#cc0000,Arial,11:Red  text><,Arial,11>https://example.com:site>

        1*0 item
        table head=0 borders=true widths=[75.0, 150.0]
        |1x1 #fff2cc: Right 1|1x1: |",
    );
}

const WORD: &str = r##"<html xmlns:o="urn:schemas-microsoft-com:office:office"><head><meta charset=utf-8><style>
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
<br clear=all style='page-break-before:always'>
<p class=MsoNormal><span style='background:yellow;mso-highlight:yellow'>High</span> <span style='display:none;mso-hide:all'>secret</span>light</p>
<table class=MsoTableGrid border=1 cellspacing=0><tr><td width=100 colspan=2 style='width:75.0pt;border:solid windowtext 1.0pt;background:#D9E2F3'><p class=MsoNormal align=center style='text-align:center'>Wide</p></td></tr><tr><td rowspan=2>a</td><td>b</td></tr><tr><td>c</td></tr></table>
<!--EndFragment--></body></html>"##;

#[test]
fn word_text_is_read() {
    let expected = "
        Title Report
        <,Aptos,12:Some ><b,Aptos,12:bold><,Aptos,12: words\\tend>

        1*0 First
        2#0=4 Four
        2#1 Inner
        2#0 Five
        page <@ffff00,Aptos,12:High><,Aptos,12: light>
        table head=0 borders=true widths=[]
        |2x1 #d9e2f3: Center <,Aptos,12:Wide>|
        |1x2: a|1x1: b|
        |1x1: c|";
    check(WORD, expected);
    // Some clipboards take the comments, and with them the style rules, out.
    let bare = WORD
        .replace("<![if !supportLists]>", "")
        .replace("<![endif]>", "");
    check(&bare, expected);
}

#[test]
fn excel_cells_are_read() {
    check(
        r##"<html><head><style><!--table {mso-displayed-decimal-separator:"\.";} .xl65 {font-weight:700; color:white; background:#4472C4; text-align:center;} td {font-size:11.0pt; font-family:Calibri, sans-serif; vertical-align:bottom;}--></style></head><body><table border=0 cellpadding=0 width=174><col width=87 span=2 style='width:65pt'><tr height=20><td class=xl65 width=87>Name</td><td class=xl65>Sum</td></tr><tr><td>a &amp; b</td><td align=right x:num>1,234.50</td></tr></table></body></html>"##,
        "
        table head=0 borders=false widths=[65.0, 65.0]
        |1x1 #4472c4 Center: <b#ffffff,Calibri,11:Name>|1x1 #4472c4 Center: <b#ffffff,Calibri,11:Sum>|
        |1x1: <,Calibri,11:a & b>|1x1 Right: <,Calibri,11:1,234.50>|",
    );
    let rich = read("<tr><td>1</td><td>2</td></tr><tr><td>3<td>4");
    assert_eq!(rich.text(), "1\t2\n3\t4");
}

#[test]
fn apple_text_has_its_real_size() {
    check(
        r#"<style type="text/css">p.p1 {margin: 0.0px 0.0px 0.0px 0.0px; font: 12.0px Helvetica} span.s1 {font: bold 14.0px 'Helvetica Neue'}</style>
        <p class="p1">Two<span class="Apple-converted-space">&nbsp; </span><span class="s1">spaces</span></p>"#,
        "<,Helvetica,12:Two  ><b,Helvetica Neue,14:spaces>",
    );
}

#[test]
fn pictures_come_from_the_html_only() {
    let html = format!(
        r#"<p>a<img src="data:image/png;base64,{PNG}" width=40 height="20px" alt="A &quot;dot&quot;"><img src="https://example.com/track.png"><img src="data:image/svg+xml;base64,PHN2Zz4="><img src="file:///etc/passwd"></p>"#
    );
    check(&html, r#"a[A "dot" Some(30.0)xSome(15.0)]"#);
    let rich = read(&html);
    assert_eq!(rich.skipped_pictures, 3);
    let Block::Paragraph(p) = &rich.blocks[0] else {
        panic!("a paragraph");
    };
    let Inline::Picture(picture) = &p.inlines[1] else {
        panic!("a picture");
    };
    assert_eq!(picture.bytes.len(), 70);
}

#[test]
fn tables_in_tables_and_headings_are_read() {
    check(
        "<table><caption>Sizes</caption><thead><tr><th>A<th>B</thead><tbody><tr><th>x<td><table><tr><td>in</table>after</tbody></table>end",
        "
        Sizes
        table head=1 borders=false widths=[]
        |1x1: <b:A>|1x1: <b:B>|
        |1x1: <b:x>|1x1: table head=0 borders=false widths=[] / |1x1: in| / after|
        end",
    );
}

#[test]
fn huge_input_is_bounded() {
    let start = std::time::Instant::now();
    for html in [
        "<div>".repeat(400_000),
        "<b>x".repeat(400_000),
        "<table><tr><td>".repeat(100_000),
        "<ul><li>".repeat(200_000),
        "<p>x".repeat(300_000),
        "<td>x".repeat(300_000),
        format!("<p {}>x", "a=1 ".repeat(500_000)),
        format!(
            "<style>{}</style><p class=a>x",
            "/**/.a{color:red}".repeat(100_000)
        ),
        format!("<style>{}", "a{".repeat(400_000)),
        "&".repeat(1_000_000),
        "&#".repeat(500_000),
        "<".repeat(1_000_000),
        "</".repeat(500_000),
        "<!-- ".repeat(400_000),
        "<style>".repeat(200_000),
        "<p style='mso-list:l0 level1 lfo1'>x".repeat(50_000),
    ] {
        let rich = read(&html);
        assert!(rich.blocks.len() <= 50_000);
    }
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

/// The clipboard holds what any page or program put there.
#[test]
fn no_html_breaks_the_reader() {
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
    ];
    let rounds: usize = std::env::var("ROUNDS").map_or(3_000, |r| r.parse().unwrap());
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |count: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % count as u64) as usize
    };
    for _ in 0..rounds {
        let html: String = (0..=next(60)).map(|_| PARTS[next(PARTS.len())]).collect();
        let run = || {
            let rich = read(&html);
            _ = rich.text();
            // Reading what was written loses no text.
            let again = read(&write(&rich));
            let words = |text: String| text.split_whitespace().collect::<String>();
            assert_eq!(words(again.text()), words(rich.text()));
        };
        assert!(std::panic::catch_unwind(run).is_ok(), "{html:?}");
    }
}
