use super::super::layout::{Cache, Options, lay_out};
use super::super::wml::Parts;
use super::super::{Docx, plain, read as reading, to_docx};
use super::*;

/// What Word writes, in short: every kind of thing that the reader knows.
const WORD: &str = r#"{\rtf1\adeflang1025\ansi\ansicpg1252\uc1\adeff31507\deff0\stshfdbch31506\deflang1033
{\fonttbl{\f0\fbidi \froman\fcharset0\fprq2{\*\panose 02020603050405020304}Times New Roman;}{\f3\fbidi \froman\fcharset2\fprq2{\*\panose 05050102010706020507}Symbol;}{\f37\fbidi \fswiss\fcharset0\fprq2{\*\falt Carlito}Calibri;}{\f40\fswiss\fcharset204\fprq2 Arial Cyr;}{\f41\fnil\fcharset128 MS Mincho{\*\falt \'82\'6c\'82\'72};}}
{\colortbl;\red0\green0\blue0;\red192\green0\blue0;\red255\green255\blue0;\red221\green235\blue247;}
{\*\defchp \f37\fs22}{\*\defpap \ql}
{\stylesheet{\ql \li0\ri0\sa160\sl259\slmult1\widctlpar\itap0\lin0\rin0 \rtlch\fcs1 \af0\afs22 \ltrch\fcs0 \f37\fs22 \snext0 \sqformat Normal;}
{\s1\ql \li0\ri0\sb240\sl259\slmult1\keep\keepn\widctlpar\outlinelevel0\itap0 \f37\fs32\cf2 \sbasedon0 \snext0 heading 1;}
{\*\cs10 \additive Default Paragraph Font;}{\*\cs15 \additive \i\cf2 \sbasedon10 Emphasis;}
{\*\ts11\tsrowd\trftsWidthB3 \snext11 Normal Table;}}
{\*\listtable{\list\listtemplateid1\listhybrid{\listlevel\levelnfc0\levelnfcn0\leveljc0\leveljcn0\levelfollow0\levelstartat1{\leveltext\leveltemplateid1\'02\'00.;}{\levelnumbers\'01;}\fi-360\li720\lin720 }{\listlevel\levelnfc4\levelnfcn4\leveljc0\levelfollow0\levelstartat1{\leveltext\'02\'01);}{\levelnumbers\'01;}\fi-360\li1440 }{\listname ;}\listid101}
{\list\listtemplateid2{\listlevel\levelnfc23\levelnfcn23\leveljc0\levelfollow0\levelstartat1{\leveltext\'01\u-3913 ?;}{\levelnumbers;}\f3\fi-360\li720 }{\listname ;}\listid102}}
{\*\listoverridetable{\listoverride\listid101\listoverridecount0\ls1}{\listoverride\listid102\listoverridecount0\ls2}{\listoverride\listid101\listoverridecount1{\lfolevel\listoverridestartat\levelstartat5}\ls3}}
{\*\revtbl {Unknown;}{Ada Lane;}}
{\info{\title Yearly plan}{\author Ada Lane}{\creatim\yr2024\mo1\dy2}}
\paperw11906\paperh16838\margl1440\margr1440\margt1440\margb1440\facingp\ftnbj\aenddoc\aftnnrlc
\sectd\titlepg\sbkpage\headery708\footery708\linex0\endnhere\sectlinegrid360\sectdefaultcl
{\headerf \pard\plain \qc \f37\fs22 First page header\par}{\headerr \pard\plain \qr \f37\fs22 Right header\par}{\headerl \pard\plain \f37\fs22 Left header\par}
{\footerr \pard\plain \qc \f37\fs22 Page {\field{\*\fldinst { PAGE  }}{\fldrslt {1}}}\par}
\pard\plain \s1\ql\sb240\sl259\slmult1\keep\keepn\outlinelevel0 \f37\fs32\cf2 {\*\bkmkstart plan}The plan{\*\bkmkend plan}\par
\pard\plain \ql \li0\ri0\sa160\sl259\slmult1\widctlpar \f37\fs22 Some {\b bold}, {\cs15\i\cf2 styled}, {\highlight3 marked}, {\f40 \'cf\'f0\'e8\'e2\'e5\'f2} and {\f41 \'93\'fa\'96\'7b} text.{\super\chftn{\footnote \pard\plain \f37\fs20 {\super\chftn} A first note.}} More{\super\chftn{\footnote\ftnalt \pard\plain \f37\fs20 {\super\chftn} An end note.}}\par
\pard \qj\li720\ri720\sb120\sa120\sl480\slmult1\brdrl\brdrs\brdrw30\brsp80\brdrcf2 \cbpat4 A quoted paragraph with a border at the left, shading, double line spacing, and enough words in it to need a second line on the page.\par
\pard \sa160\sl259\slmult1 {\*\atrfstart 0}Checked{\*\atrfend 0}{\*\atnid AL}{\*\atnauthor Ada Lane}\chatn{\*\annotation{\*\atnref 0}{\*\atndate 1203972766}\pard\plain \f37\fs20 Is this right?\par} words. {\revised\revauth1\revdttm1203972766 Added.}{\deleted\revauthdel1\revdttmdel1203972766 Removed.} See {\field{\*\fldinst { HYPERLINK "https://example.com/a" }}{\fldrslt {\ul\cf2 the site}}}.\par
{\listtext\pard\plain 1.\tab}\pard \ql\fi-360\li720\sa160\ls1\ilvl0 First\par {\listtext a)\tab}\pard \fi-360\li1440\sa160\ls1\ilvl1 Inner\par {\listtext 2.\tab}\pard \fi-360\li720\sa160\ls1 Second\par
{\listtext\f3 \'b7\tab}\pard \fi-360\li720\sa160\ls2 A dot\par {\listtext 5.\tab}\pard \fi-360\li720\sa160\ls3 Starts at five\par
\pard{\pntext\f3 \'b7\tab}{\*\pn\pnlvlblt\pnf3\pnindent360{\pntxtb\'b7}}\fi-360\li720 Old dot\par
\trowd\trgaph108\trleft-108\trhdr\trbrdrt\brdrs\brdrw10\trbrdrl\brdrs\brdrw10\trbrdrb\brdrs\brdrw10\trbrdrr\brdrs\brdrw10\trbrdrh\brdrs\brdrw10\trbrdrv\brdrs\brdrw10\clvertalc\clcbpat4\cellx3000\clcbpat4\cellx6000\clcbpat4\cellx9000
\pard\plain\intbl\f37\fs22 {\b City\cell Rooms\cell Notes\cell}\row
\trowd\trgaph108\trleft-108\trbrdrt\brdrs\brdrw10\trbrdrl\brdrs\brdrw10\trbrdrb\brdrs\brdrw10\trbrdrr\brdrs\brdrw10\trbrdrh\brdrs\brdrw10\trbrdrv\brdrs\brdrw10\clvmgf\cellx3000\clmgf\cellx6000\clmrg\cellx9000
\pard\intbl Tall\cell Wide\cell\cell\row
\trowd\trgaph108\trleft-108\trbrdrt\brdrs\brdrw10\trbrdrl\brdrs\brdrw10\trbrdrb\brdrs\brdrw10\trbrdrr\brdrs\brdrw10\trbrdrh\brdrs\brdrw10\trbrdrv\brdrs\brdrw10\clvmrg\cellx3000\cellx6000\cellx9000
\pard\intbl\cell One\cell \pard\intbl\itap2 in1\nestcell{\nonesttables\par}in2\nestcell{\nonesttables\par}{\*\nesttableprops\trowd\trbrdrt\brdrs\trbrdrl\brdrs\trbrdrb\brdrs\trbrdrr\brdrs\trbrdrv\brdrdb\brdrw15\cellx1200\cellx2400\nestrow}{\nonesttables\par}\pard\intbl after\cell\row
\pard\plain\f37\fs22 {\shp{\*\shpinst\shpleft4500\shptop200\shpright8000\shpbottom1500\shpfhdr0\shpbxcolumn\shpbypara\shpwr2\shpwrk0\shpfblwtxt0\shpz1{\sp{\sn shapeType}{\sv 202}}{\sp{\sn fillColor}{\sv 16247773}}{\sp{\sn lineColor}{\sv 192}}{\sp{\sn lineWidth}{\sv 19050}}{\shptxt \pard\plain\qc\f37\fs22 Text in a box\par}}{\shprslt{\*\do\dobxcolumn Text in a box again}}}Beside the box there is text that goes around it, because the shape says so.\par
\sect\sectd\sbknone\cols2\colsx720\linebetcol \pard\plain\f37\fs22\sa160 Left column text.\column Right column text.\par
\sect\sectd\sbkpage\pgwsxn15840\pghsxn12240\lndscpsxn\marglsxn720\margrsxn720 {\header \pard\plain\f37\fs22 Wide header\par}\pard\plain\f37\fs22 A wide page.\par}"#;

fn parts(source: &str) -> Parts {
    read(source.as_bytes()).unwrap().0
}

/// A document with fonts and colors to refer to.
fn body(source: &str) -> String {
    let head = r"{\rtf1\ansi\deff0{\fonttbl{\f0 Arial;}{\f1\fcharset204 Arial Cyr;}{\f2\fcharset2 Symbol;}{\f3\fcharset128 MS Mincho;}}{\colortbl;\red192\green0\blue0;\red255\green255\blue0;}";
    parts(&format!("{head}{source}}}")).body.xml
}

/// The words, with a line for each paragraph.
fn words(xml: &str) -> String {
    let mut out = String::new();
    for paragraph in xml.split("</w:p>") {
        for text in paragraph.split("<w:t xml:space=\"preserve\">").skip(1) {
            out.push_str(text.split("</w:t>").next().unwrap());
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

/// The part before some text, from the last place where something opens.
fn around<'a>(xml: &'a str, text: &str, open: &str) -> &'a str {
    let at = xml.find(&format!(">{text}<")).expect("the text");
    let start = xml[..at].rfind(open).expect("something around it");
    &xml[start..at]
}

fn drawn(bytes: &[u8]) -> usize {
    let made = to_docx(bytes).unwrap().unwrap();
    let docx = Docx::open(&made.bytes).unwrap();
    let pages = lay_out(&docx, Options::default(), &mut Cache::default()).unwrap();
    pages.total
}

const QUOTED: &str = "A quoted paragraph with a border at the left, shading, double line spacing, and enough words in it to need a second line on the page.";

#[test]
fn a_file_like_words_reads_as_it_looks_there() {
    let parts = parts(WORD);
    let xml = &parts.body.xml;
    assert_eq!(
        words(xml).lines().take(4).collect::<Vec<_>>(),
        [
            "The plan",
            "Some bold, styled, marked, \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} and \u{65e5}\u{672c} text. More",
            QUOTED,
            "Checked words. Added. See the site.",
        ]
    );
    let title = around(xml, "The plan", "<w:p>");
    assert!(
        title.contains(r#"<w:pStyle w:val="Heading1"/></w:pPr>"#),
        "{title}"
    );
    assert!(title.contains(r#"w:name="plan"/>"#));
    let styled = around(xml, "styled", "<w:r>");
    assert!(
        styled.contains(r#"<w:rPr><w:rStyle w:val="Emphasis"/></w:rPr>"#),
        "{styled}"
    );
    assert!(around(xml, "marked", "<w:r>").contains(r#"<w:highlight w:val="yellow"/>"#));
    let quoted = around(xml, QUOTED, "<w:p>");
    for part in [
        r#"w:line="480" w:lineRule="auto""#,
        r#"w:before="120""#,
        r#"<w:ind w:left="720" w:right="720"/>"#,
        r#"<w:left w:val="single" w:sz="12" w:space="4" w:color="C00000"/>"#,
        r#"w:fill="DDEBF7""#,
        r#"<w:jc w:val="both"/>"#,
    ] {
        assert!(quoted.contains(part), "{part} is missing in {quoted}");
    }

    assert_eq!(words(&parts.footnotes[0].text.xml), " A first note.");
    assert_eq!(words(&parts.endnotes[0].text.xml), " An end note.");
    assert_eq!(parts.note_formats[1], Some("lowerRoman"));
    let [comment] = &parts.comments[..] else {
        panic!("not one comment");
    };
    assert_eq!(words(&comment.text.xml), "Is this right?");
    assert_eq!(
        (&*comment.by.author, &*comment.initials),
        ("Ada Lane", "AL")
    );
    assert_eq!(comment.by.date.as_deref(), Some("2024-03-05T10:30:00Z"));
    let checked = &xml[xml.find("<w:commentRangeStart").unwrap()..];
    let checked = &checked[..checked.find("<w:commentRangeEnd").unwrap()];
    assert_eq!(words(checked), "Checked");
    assert!(xml.contains(r#"<w:ins w:id=""#) && xml.contains("Removed.</w:delText>"));
    assert!(xml.contains("https://example.com/a"));

    let headers: Vec<_> = parts.bands.iter().map(|b| (b.0, words(&b.1.xml))).collect();
    assert_eq!(
        headers,
        [
            (true, "First page header".to_owned()),
            (true, "Right header".into()),
            (true, "Left header".into()),
            (false, "Page 1".into()),
            (true, "Wide header".into()),
        ]
    );
    assert!(!xml.contains("<w:lnNumType") && !xml.contains("<w:docGrid"));
    assert!(parts.even_and_odd);
    assert_eq!(
        xml.matches("<w:sectPr>").count(),
        2,
        "and the last one is apart"
    );
    assert!(xml.contains(r#"<w:cols w:num="2" w:sep="1" w:space="720"/>"#));
    assert!(parts.section.contains(r#"w:orient="landscape""#));
    assert!(xml.contains("Text in a box<") && !xml.contains("box again"));
    assert_eq!(parts.properties.title, "Yearly plan");
    assert_eq!(drawn(WORD.as_bytes()), 2);
}

#[test]
fn styles_say_only_what_differs_from_the_one_below() {
    let parts = parts(WORD);
    let style = |name: &str| parts.styles.iter().find(|s| s.name == name).unwrap();
    let heading = style("heading 1");
    assert_eq!(heading.based_on.as_deref(), Some("Normal"));
    assert_eq!(heading.chars.size, Some(32));
    assert_eq!(heading.chars.fonts.latin, None, "the same as below it");
    assert_eq!(heading.para.outline, Some(0));
    assert_eq!(
        heading.para.after,
        Some(0),
        "there is space below the other"
    );
    assert!(style("Normal").is_default);
    assert_eq!(style("Emphasis").chars.italic, Some(true));
}

#[test]
fn lists_keep_their_numbers() {
    let parts = parts(WORD);
    let list = |text: &str| {
        let around = around(&parts.body.xml, text, "<w:p>");
        let (_, rest) = around.split_once("<w:numPr>").expect("a list");
        let numbers = rest.split("</w:numPr>").next().unwrap();
        let values = numbers.split('"').skip(1).step_by(2);
        let mut values = values.map(|n| n.parse::<usize>().unwrap());
        let (level, number) = (values.next().unwrap(), values.next().unwrap());
        let of = &parts.list_uses[number - 1];
        (
            parts.lists[of.list].levels[level].clone(),
            of.changes.clone(),
        )
    };
    let (first, _) = list("First");
    assert_eq!((&*first.text, first.format), ("%1.", "decimal"));
    let (inner, _) = list("Inner");
    assert_eq!((&*inner.text, inner.format), ("%2)", "lowerLetter"));
    assert_eq!(
        (inner.para.left, inner.para.first),
        (Some(1440), Some(-360))
    );
    assert_eq!(&*list("A dot").0.text, "\u{f0b7}");
    assert_eq!(list("Starts at five").1, [(0, Some(5), None)]);
    let (old, _) = list("Old dot");
    assert_eq!((&*old.text, old.format), ("\u{f0b7}", "bullet"));
    assert_eq!(old.chars.fonts.latin.as_deref(), Some("Symbol"));

    // A list that the file doesn't describe leaves the mark that it brings.
    let xml = body(r"\pard\ls9{\listtext 3.\tab}Three\par");
    assert_eq!(words(&xml), "3.Three");
    assert!(xml.contains("<w:tab/>") && !xml.contains("<w:numPr>"));
}

#[test]
fn tables_keep_merged_cells_and_tables_inside() {
    let xml = parts(WORD).body.xml;
    assert_eq!(xml.matches("<w:tbl>").count(), 2);
    let one = around(&xml, "One", "<w:tr>");
    assert!(one.contains("<w:vMerge/>"), "{one}");
    let wide = around(&xml, "Wide", "<w:tc>");
    assert!(wide.contains(r#"<w:gridSpan w:val="2"/>"#), "{wide}");
    let head = around(&xml, "City", "<w:tr>");
    assert!(head.contains("<w:tblHeader/>") && head.contains(r#"w:fill="DDEBF7""#));
    assert!(head.contains(r#"<w:vAlign w:val="center"/>"#));
    let inner = around(&xml, "in1", "<w:tbl>");
    assert!(inner.contains(r#"<w:insideV w:val="double""#), "{inner}");
    let after = &xml[xml.find(">in2<").unwrap()..];
    let (inside, _) = after.split_once(">after<").unwrap();
    assert_eq!(inside.matches("</w:tbl>").count(), 1);
    assert_eq!(inside.matches("</w:tc>").count(), 1, "in the same cell");
}

#[test]
fn text_is_read_in_the_code_page_of_its_font() {
    let xml = body(r"{\f1 \'e4\'e0} {\f3 \'93\'fa\'96\'7b} \'e9");
    assert_eq!(words(&xml), "\u{434}\u{430} \u{65e5}\u{672c} \u{e9}");
    let xml = parts(r"{\rtf1\ansi\ansicpg1251 \'e4\'e0}").body.xml;
    assert_eq!(words(&xml), "\u{434}\u{430}");
    assert_eq!(words(&parts(r"{\rtf1\mac caf\'8e}").body.xml), "caf\u{e9}");
    let xml = body(r"{\f2 \'b7}");
    assert!(
        xml.contains(r#"<w:sym w:font="Symbol" w:char="F0B7"/>"#),
        "{xml}"
    );
    // One stands in for the character, however it is written.
    let xml = body(r"\u8364?5 \u8220\ldblquote x\uc0\u8221 \u-10179\u-8704 y");
    assert_eq!(words(&xml), "\u{20ac}5 \u{201c}x\u{201d}\u{1f600}y");
    // The text alone comes the same way.
    let source = br"{\rtf1\ansi{\fonttbl{\f1\fcharset204 A;}}{\f1 \'e4\'e0} \'e9\par}";
    assert_eq!(
        plain::text(source).unwrap().unwrap(),
        "\u{434}\u{430} \u{e9}\n"
    );
}

#[test]
fn formatting_ends_with_its_group_and_can_be_turned_off() {
    let xml = body(r"\b one {\b0\i two} three\plain  four");
    assert!(around(&xml, "one ", "<w:r>").contains("<w:b/>"));
    let two = around(&xml, "two", "<w:r>");
    assert!(two.contains("<w:i/>") && !two.contains("<w:b"), "{two}");
    assert!(around(&xml, " three", "<w:r>").contains("<w:b/>"));
    assert!(!around(&xml, " four", "<w:r>").contains("<w:b"));

    // Text that is not bold in a bold style has to say so.
    let source = r"{\rtf1{\stylesheet{\s0 Normal;}{\s1\b\qc heading 1;}}\pard\s1\qc\b Bold {\b0 not}\par\pard\s1\ql\b Left\par}";
    let xml = parts(source).body.xml;
    assert!(!around(&xml, "Bold ", "<w:r>").contains("<w:b"));
    assert!(around(&xml, "not", "<w:r>").contains(r#"<w:b w:val="0"/>"#));
    assert!(!around(&xml, "Bold ", "<w:p>").contains("<w:jc"));
    assert!(around(&xml, "Left", "<w:p>").contains(r#"<w:jc w:val="left"/>"#));
}

#[test]
fn pictures_come_along_and_the_others_are_counted() {
    let png = super::super::convert::tests::png(4, 2);
    let hex: String = png.iter().map(|b| format!("{b:02x}")).collect();
    let picture = format!(r"{{\pict\pngblip\picwgoal1440\pichgoal720\piccropl720 {hex}}}");
    let source = format!(
        r"{{\rtf1 A{{\*\shppict{picture}}}{{\nonshppict{{\pict\wmetafile8 00}}}}{{\pict\wmetafile8 0011}}B\par}}"
    );
    let (found, notes) = read(source.as_bytes()).unwrap();
    assert_eq!(notes, ["1 picture is left out because it can't be read."]);
    let xml = &found.body.xml;
    assert_eq!(words(xml), "AB");
    assert!(xml.contains(r#"cx="457200" cy="457200""#), "{xml}");
    assert!(xml.contains(r#"<a:srcRect l="50000""#), "{xml}");

    // A picture in a group of shapes has its place on the scale of the group.
    let source = r"{\rtf1{\shpgrp{\*\shpinst\shpleft1000\shptop0\shpright3000\shpbottom2000\shpbxpage\shpbypage\shpwr3{\sp{\sn groupLeft}{\sv 0}}{\sp{\sn groupTop}{\sv 0}}{\sp{\sn groupRight}{\sv 200}}{\sp{\sn groupBottom}{\sv 200}}{\shp{\*\shpinst{\sp{\sn relLeft}{\sv 100}}{\sp{\sn relTop}{\sv 50}}{\sp{\sn relRight}{\sv 200}}{\sp{\sn relBottom}{\sv 100}}{\sp{\sn shapeType}{\sv 75}}{\sp{\sn pib}{\sv PICTURE}}{\sp{\sn wzDescription}{\sv A boat}}}}}}x\par}";
    let xml = parts(&source.replace("PICTURE", &picture)).body.xml;
    for part in [
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>1270000</wp:posOffset>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>317500</wp:posOffset>"#,
        r#"<wp:extent cx="635000" cy="317500"/>"#,
        r#"descr="A boat""#,
    ] {
        assert!(xml.contains(part), "{part} is missing in {xml}");
    }
}

#[test]
fn fields_keep_their_code_and_form_boxes_show_their_state() {
    let xml = body(
        r#"{\field{\*\fldinst{ SYMBOL 183 \\f "Symbol"}}{\fldrslt}}{\field{\*\fldinst FORMCHECKBOX {\*\formfield{\fftype1\ffres1\ffdefres0{\*\ffname a}}}}{\fldrslt}} {\field{\*\fldinst IF {\field{\*\fldinst PAGE}{\fldrslt 1}} = 1}{\fldrslt first}}"#,
    );
    assert!(
        xml.contains(r#"<w:sym w:font="Symbol" w:char="F0B7"/>"#),
        "{xml}"
    );
    assert_eq!(words(&xml), "\u{2612} first");
    assert_eq!(xml.matches(r#"w:fldCharType="begin""#).count(), 1);
    assert!(xml.contains("IF 1 = 1"), "{xml}");
}

/// TextEdit leaves out what others repeat, and has ways of its own for lists.
#[test]
fn files_of_apple_programs_look_as_they_do_there() {
    let source = r"{\rtf1\ansi\ansicpg1252\cocoartf2870{\fonttbl\f0\fswiss\fcharset0 Helvetica;\f1\froman\fcharset0 Georgia-Bold;}{\colortbl;\red255\green255\blue255;\red255\green255\blue0;}
{\*\listtable{\list\listtemplateid1\listhybrid{\listlevel\levelnfc23\levelnfcn23\leveljc0\leveljcn0\levelfollow0\levelstartat1\levelspace360\levelindent0{\*\levelmarker \{disc\}}{\leveltext\leveltemplateid1\'01\uc0\u8226 ;}{\levelnumbers;}\fi-360\li720\lin720 }{\listname ;}\listid1}}{\*\listoverridetable{\listoverride\listid1\listoverridecount0\ls1}}
\pard\tx220\tx720\li720\fi-720\ls1\ilvl0\f1\b \cf0 {\listtext	\uc0\u8226 	}Dot\cb2 marked\cb1 not\
\itap1\trowd \clpadl80\clpadt40\cellx4000 \cellx8000 \pard\intbl\itap1 a\cell
\itap2\trowd \cellx4320 \cellx8640 \pard\intbl\itap2 in\nestcell \pard\intbl\itap2 ner\nestcell \lastrow\nestrow\cell \lastrow\row
\pard end}";
    let xml = parts(source).body.xml;
    let dot = around(&xml, "Dot", "<w:p>");
    assert!(
        dot.contains(r#"w:left="720""#) && dot.contains(r#"w:hanging="500""#),
        "{dot}"
    );
    assert!(dot.contains(r#"w:ascii="Georgia""#) && !xml.contains("\u{2022}"));
    assert!(around(&xml, "marked", "<w:r>").contains(r#"w:fill="FFFF00""#));
    assert!(!around(&xml, "not", "<w:r>").contains("<w:shd"));
    let cell = around(&xml, "a", "<w:tc>");
    assert!(cell.contains(r#"<w:tcW w:w="4000""#), "{cell}");
    assert!(cell.contains(r#"<w:left w:w="80""#), "{cell}");
    let inner = around(&xml, "in", "<w:tbl>");
    assert!(inner.contains(r#"w:type="pct""#), "{inner}");
}

#[test]
fn equations_show_their_text_and_a_note_says_so() {
    let source = r"{\rtf1 A {\mmath{\*\moMath{\mr x=}{\mf{\mfPr{\mtype lin}}{\mnum{\mr a}}{\mden{\mr b}}}}{\mmathPict{\pict\wmetafile8 00}}} end\par}";
    let (parts, notes) = read(source.as_bytes()).unwrap();
    assert_eq!(words(&parts.body.xml), "A x=ab end");
    assert_eq!(notes, ["Equations show as plain text."]);
}

#[test]
fn the_text_of_a_document_can_be_searched_and_read() {
    let made = to_docx(WORD.as_bytes()).unwrap().unwrap();
    let docx = Docx::open(&made.bytes).unwrap();
    let text = reading::to_markdown(&docx);
    for part in [
        "# The plan",
        "1. First",
        "- A dot",
        "| City |",
        "[^1]: A first note.",
    ] {
        assert!(text.contains(part), "{part} is missing:\n{text}");
    }
}

#[test]
fn damaged_and_hostile_files_do_no_harm() {
    let check = |bytes: &[u8]| {
        if let Some(Ok(made)) = to_docx(bytes) {
            Docx::open(&made.bytes).unwrap();
        }
        plain_text(bytes, 100_000);
    };
    for end in (0..WORD.len()).step_by(7) {
        check(&WORD.as_bytes()[..end]);
    }
    let mut seed = 7_u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    for _ in 0..400 {
        let mut bytes = WORD.as_bytes().to_vec();
        for _ in 0..12 {
            let (at, from) = (next() % bytes.len(), next() % bytes.len());
            // Pieces that move keep more of the words whole than single bytes do.
            let length = (next() % 40).min(bytes.len() - at.max(from));
            bytes.copy_within(from..from + length, at);
        }
        check(&bytes);
    }
    let row = r"\trowd\cellx-99999999999999999999\cellx99999999999\intbl a\cell b\cell\row ";
    for source in [
        "{".repeat(200_000),
        r"{\footnote x".repeat(20_000),
        r"{\shp{\*\shpinst{\shptxt x".repeat(20_000),
        r"{\field{\*\fldinst PAGE}{\fldrslt ".repeat(20_000),
        r"{\header x\par}".repeat(20_000),
        r"\cellx1".repeat(100_000),
        r"\tx1".repeat(100_000),
        row.repeat(3_000),
        r"\par".repeat(200_000),
        r"{\b a}{\i b}".repeat(100_000),
        r"\ls1{\listtext 9223372036854775807.}a\par ".repeat(2_000),
        r"\pard{\*\pn\pnlvlbody\pnstart2}a\par\pard{\*\pn\pnlvlblt}b\par".repeat(20_000),
        r"\bin99999999999 ".into(),
        r"\itap99999\intbl a\nestcell\nestrow ".repeat(3_000),
    ] {
        let start = std::time::Instant::now();
        check(format!(r"{{\rtf1 {source}").as_bytes());
        let spent = start.elapsed();
        assert!(spent.as_secs() < 60, "{spent:?}");
    }
}

#[test]
fn a_document_that_is_too_long_is_not_cut_short() {
    let source = format!(r"{{\rtf1 {}", r"{\b a}{\i b}".repeat(150_000));
    let error = to_docx(source.as_bytes()).unwrap().unwrap_err();
    assert!(error.contains("too long"), "{error}");
    let text = plain::text(source.as_bytes()).unwrap().unwrap();
    assert_eq!(text.trim_end().len(), 300_000, "the text is all there");
}
