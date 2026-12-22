//! Makes long documents and presentations, and times the engine on them.
//!
//!     cargo run --release -p cowork-office --example long_documents -- make <folder> [pages]
//!     cargo run --release -p cowork-office --example long_documents -- time <file>...
//!     cargo run --release -p cowork-office --example long_documents -- sum <file>...
//!
//! `time` does what the app does with an open document: shows it, finds a word, types, and undoes.
//! `sum` prints a checksum of all that is drawn, to compare two versions of the engine. Run `time`
//! with one file under `/usr/bin/time -l` to see the memory of the whole process.
//!
//! `make` also writes a presentation with a quarter as many slides, which `time` opens, draws, and
//! edits.
//!
//! macOS can make a .doc file from the .rtf file: `textutil -convert doc long-2000.rtf`.

use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use cowork_office::docs::session::{Session, Toggle, save};
use cowork_office::docs::to_docx;
use cowork_office::render::PageSelection;
use cowork_office::slides::{self, Deck, DrawOptions, Files};
use serde_json::{Value, json};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type Outcome = Result<(), Box<dyn Error>>;

const WORDS: [&str; 16] = [
    "north",
    "south",
    "river",
    "stone",
    "paper",
    "cloud",
    "green",
    "metal",
    "amber",
    "field",
    "ocean",
    "maple",
    "carries",
    "between",
    "following",
    "considerable",
];

/// What a document is made of, in any format.
enum Piece {
    Heading(String),
    Text(String),
    /// Text with a footnote.
    Noted(String, String),
    Item(String),
    Table(Vec<[String; 3]>),
}

/// Words that look random and are the same in every run.
struct Words(u64);

impl Words {
    fn text(&mut self, count: usize) -> String {
        let mut out = String::new();
        for i in 0..count {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            let word = WORDS[(self.0 % WORDS.len() as u64) as usize];
            out.push_str(if i == 0 { "" } else { " " });
            out.push_str(word);
        }
        out.push('.');
        out
    }
}

/// About `pages` pages of a report: headings, text, lists, tables, and footnotes.
fn report(pages: usize) -> Vec<Piece> {
    let mut words = Words(0x2545_F491_4F6C_DD1D);
    let mut out = Vec::new();
    for page in 1..=pages {
        out.push(Piece::Heading(format!("Part {page}: {}", words.text(4))));
        for _ in 0..4 {
            out.push(Piece::Text(words.text(85)));
        }
        if page % 3 == 0 {
            out.push(Piece::Noted(words.text(20), words.text(15)));
        }
        if page % 5 == 0 {
            let rows = (0..6).map(|_| [words.text(3), words.text(5), words.text(2)]);
            out.push(Piece::Table(rows.collect()));
        } else {
            out.extend((0..4).map(|_| Piece::Item(words.text(12))));
        }
    }
    out
}

fn docx(path: &Path, report: &[Piece]) -> Outcome {
    let word = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let office = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let package = "http://schemas.openxmlformats.org/package/2006";
    let types = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let head = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let run = |text: &str| format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#);
    let plain = |text: &str| format!("<w:p>{}</w:p>", run(text));
    let field = |code: &str| {
        format!(r#"<w:fldSimple w:instr=" {code} "><w:r><w:t>1</w:t></w:r></w:fldSimple>"#)
    };
    let mut body = String::new();
    let mut notes = String::new();
    let mut note = 0;
    for piece in report {
        match piece {
            Piece::Heading(text) => write!(
                body,
                r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>{}</w:p>"#,
                run(text)
            )?,
            Piece::Text(text) => {
                // Words in bold divide the text into runs, as in real documents.
                let (first, rest) = text.split_at(text.len() / 2);
                write!(
                    body,
                    r#"<w:p>{}<w:r><w:rPr><w:b/></w:rPr><w:t>bold</w:t></w:r>{}</w:p>"#,
                    run(first),
                    run(rest)
                )?;
            }
            Piece::Noted(text, about) => {
                note += 1;
                write!(
                    body,
                    r#"<w:p>{}<w:r><w:footnoteReference w:id="{note}"/></w:r></w:p>"#,
                    run(text)
                )?;
                write!(
                    notes,
                    r#"<w:footnote w:id="{note}"><w:p><w:r><w:footnoteRef/></w:r>{}</w:p></w:footnote>"#,
                    run(about)
                )?;
            }
            Piece::Item(text) => write!(
                body,
                r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>{}</w:p>"#,
                run(text)
            )?,
            Piece::Table(rows) => {
                body.push_str(r#"<w:tbl><w:tblPr><w:tblW w:w="9000" w:type="dxa"/><w:tblBorders><w:top w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/></w:tblBorders></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid>"#);
                for row in rows {
                    let cells = row.iter().map(|c| format!("<w:tc>{}</w:tc>", plain(c)));
                    write!(body, "<w:tr>{}</w:tr>", cells.collect::<String>())?;
                }
                body.push_str("</w:tbl>");
            }
        }
    }
    let parts = [
        (
            "[Content_Types].xml",
            format!(
                r#"{head}<Types xmlns="{package}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{types}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{types}.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="{types}.numbering+xml"/><Override PartName="/word/footnotes.xml" ContentType="{types}.footnotes+xml"/><Override PartName="/word/footer1.xml" ContentType="{types}.footer+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"{head}<Relationships xmlns="{package}/relationships"><Relationship Id="rId1" Type="{office}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"{head}<Relationships xmlns="{package}/relationships"><Relationship Id="rId1" Type="{office}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{office}/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="{office}/footnotes" Target="footnotes.xml"/><Relationship Id="rId4" Type="{office}/footer" Target="footer1.xml"/></Relationships>"#
            ),
        ),
        (
            "word/styles.xml",
            format!(
                r#"{head}<w:styles xmlns:w="{word}"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="240"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style></w:styles>"#
            ),
        ),
        (
            "word/numbering.xml",
            format!(
                r#"{head}<w:numbering xmlns:w="{word}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        ),
        (
            "word/footnotes.xml",
            format!(r#"{head}<w:footnotes xmlns:w="{word}">{notes}</w:footnotes>"#),
        ),
        (
            "word/footer1.xml",
            format!(
                r#"{head}<w:ftr xmlns:w="{word}"><w:p>{}{}{}{}</w:p></w:ftr>"#,
                run("Page "),
                field("PAGE"),
                run(" of "),
                field("NUMPAGES")
            ),
        ),
        (
            "word/document.xml",
            format!(
                r#"{head}<w:document xmlns:w="{word}" xmlns:r="{office}"><w:body>{body}<w:sectPr><w:footerReference w:type="default" r:id="rId4"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720"/></w:sectPr></w:body></w:document>"#
            ),
        ),
    ];
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    for (name, text) in parts {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(text.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}

fn rtf(path: &Path, report: &[Piece]) -> Outcome {
    let mut out = String::from(
        r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}{\stylesheet{\s0 Normal;}{\s1\keepn\outlinelevel0\b\fs32 heading 1;}}\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440{\footer\pard Page {\field{\*\fldinst PAGE}{\fldrslt 1}} of {\field{\*\fldinst NUMPAGES}{\fldrslt 1}}\par}",
    );
    for piece in report {
        match piece {
            Piece::Heading(text) => {
                write!(
                    out,
                    r"\pard\plain\s1\keepn\outlinelevel0\sb240\sa120\b\fs32 {text}\par "
                )?;
            }
            Piece::Text(text) => {
                let (first, rest) = text.split_at(text.len() / 2);
                write!(out, r"\pard\plain\sa120\fs22 {first}{{\b bold}}{rest}\par ")?;
            }
            Piece::Noted(text, about) => {
                write!(
                    out,
                    r"\pard\plain\sa120\fs22 {text}{{\super\chftn{{\footnote\pard\plain\fs20 {{\super\chftn}} {about}}}}}\par "
                )?;
            }
            Piece::Item(text) => {
                write!(
                    out,
                    r"\pard\plain\sa120\fi-360\li720\fs22 \bullet\tab {text}\par "
                )?;
            }
            Piece::Table(rows) => {
                for row in rows {
                    out.push_str(
                        r"\trowd\trgaph108\cellx3000\cellx6000\cellx9000\pard\plain\intbl\fs22 ",
                    );
                    for cell in row {
                        write!(out, r"{cell}\cell ")?;
                    }
                    out.push_str(r"\row ");
                }
            }
        }
        out.push('\n');
    }
    out.push('}');
    Ok(fs::write(path, out)?)
}

fn odt(path: &Path, report: &[Piece]) -> Outcome {
    let names = ["office", "style", "text", "table"]
        .map(|n| format!(r#"xmlns:{n}="urn:oasis:names:tc:opendocument:xmlns:{n}:1.0""#));
    let names = names.join(" ");
    let fo = "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
    let mut body = String::new();
    let mut notes = 0;
    let mut in_list = false;
    for piece in report {
        let is_item = matches!(piece, Piece::Item(_));
        if is_item != in_list {
            body.push_str(if is_item {
                "<text:list>"
            } else {
                "</text:list>"
            });
            in_list = is_item;
        }
        match piece {
            Piece::Heading(text) => {
                write!(
                    body,
                    r#"<text:h text:style-name="H" text:outline-level="1">{text}</text:h>"#
                )?;
            }
            Piece::Text(text) => {
                let (first, rest) = text.split_at(text.len() / 2);
                write!(
                    body,
                    r#"<text:p text:style-name="P">{first}<text:span text:style-name="B">bold</text:span>{rest}</text:p>"#
                )?;
            }
            Piece::Noted(text, about) => {
                notes += 1;
                write!(
                    body,
                    r#"<text:p text:style-name="P">{text}<text:note text:id="n{notes}" text:note-class="footnote"><text:note-citation>{notes}</text:note-citation><text:note-body><text:p>{about}</text:p></text:note-body></text:note></text:p>"#
                )?;
            }
            Piece::Item(text) => {
                write!(
                    body,
                    r#"<text:list-item><text:p text:style-name="P">{text}</text:p></text:list-item>"#
                )?;
            }
            Piece::Table(rows) => {
                body.push_str(
                    r#"<table:table><table:table-column table:number-columns-repeated="3"/>"#,
                );
                for row in rows {
                    let cells = row.iter().map(|c| {
                        format!(r"<table:table-cell><text:p>{c}</text:p></table:table-cell>")
                    });
                    write!(
                        body,
                        "<table:table-row>{}</table:table-row>",
                        cells.collect::<String>()
                    )?;
                }
                body.push_str("</table:table>");
            }
        }
    }
    if in_list {
        body.push_str("</text:list>");
    }
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content {names} xmlns:fo="{fo}" office:version="1.3"><office:automatic-styles><style:style style:name="P" style:family="paragraph"><style:paragraph-properties fo:margin-bottom="0.2cm"/><style:text-properties fo:font-size="11pt"/></style:style><style:style style:name="H" style:family="paragraph"><style:paragraph-properties fo:margin-top="0.4cm" fo:margin-bottom="0.2cm" fo:keep-with-next="always"/><style:text-properties fo:font-size="16pt" fo:font-weight="bold"/></style:style><style:style style:name="B" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style></office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
    );
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#;
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("mimetype", stored)?;
    zip.write_all(b"application/vnd.oasis.opendocument.text")?;
    for (name, text) in [
        ("content.xml", content.as_str()),
        ("META-INF/manifest.xml", manifest),
    ] {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(text.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}

fn make(folder: &Path, pages: usize) -> Outcome {
    fs::create_dir_all(folder)?;
    let report = report(pages);
    docx(&folder.join(format!("long-{pages}.docx")), &report)?;
    rtf(&folder.join(format!("long-{pages}.rtf")), &report)?;
    odt(&folder.join(format!("long-{pages}.odt")), &report)?;
    pptx(&folder.join(format!("long-{}.pptx", pages / 4)), pages / 4)
}

fn pptx(path: &Path, count: usize) -> Outcome {
    let slides: Vec<Value> = (0..count)
        .map(|i| match i % 4 {
            0 => json!({"layout": "section", "title": format!("Part {}", i / 4 + 1)}),
            1 => json!({"layout": "table", "title": format!("Table {i}"), "table": {"rows": [
                ["Region", "Units", "Price"], ["North", i, i * 3], ["South", i + 1, i * 5]]}}),
            2 => json!({"layout": "chart", "title": format!("Chart {i}"), "chart": {
                "type": "column", "categories": ["A", "B", "C"],
                "series": [{"name": "Units", "values": [i, i + 4, i + 2]}]}}),
            _ => json!({"layout": "content", "title": format!("Slide {i}"),
                "body": WORDS.map(|w| format!("- The {w} region in this quarter")).join("\n")}),
        })
        .collect();
    let spec = json!({"title": "Long", "slides": slides});
    let (deck, _) = slides::create(spec.as_object().ok_or("no outline")?, &Files::default())?;
    fs::write(path, deck.save()?)?;
    Ok(())
}

fn took(what: &str, start: Instant) {
    println!(
        "  {what:<28} {:8.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
}

fn time_slides(bytes: &[u8]) -> Outcome {
    let start = Instant::now();
    let mut deck = Deck::open(bytes)?;
    let list = deck.slides()?;
    took(&format!("opened {} slides", list.len()), start);
    let draw = |deck: &Deck, index: usize| {
        let options = DrawOptions {
            prompts: true,
            ..DrawOptions::default()
        };
        deck.draw(&list[index].part, index + 1, options)
    };
    let start = Instant::now();
    draw(&deck, 0)?;
    took("drew the first slide", start);
    let start = Instant::now();
    for index in 0..list.len() {
        draw(&deck, index)?;
    }
    took("drew all slides", start);
    let mut versions = Vec::new();
    for index in [0, list.len() / 2, list.len() - 1] {
        let slide = &list[index].id;
        for (what, op) in [
            (
                "changed notes",
                json!({"op": "set_notes", "slide": slide, "text": "New"}),
            ),
            (
                "copied a slide",
                json!({"op": "duplicate_slide", "slide": slide}),
            ),
            (
                "moved a slide",
                json!({"op": "move_slide", "slide": slide, "position": 2}),
            ),
        ] {
            let start = Instant::now();
            versions.push(deck.clone());
            deck.edit(&[op], &Files::default())?;
            deck.slides()?;
            draw(&deck, index)?;
            took(&format!("{what} at {}", index + 1), start);
        }
    }
    let start = Instant::now();
    let bytes = deck.save()?;
    took(&format!("saved {} bytes", bytes.len()), start);
    Ok(())
}

fn time(path: &str) -> Outcome {
    let bytes = fs::read(path)?;
    println!("{path} ({:.1} MB)", bytes.len() as f64 / 1e6);
    if path.ends_with(".pptx") || path.ends_with(".ppt") {
        return time_slides(&bytes);
    }
    let start = Instant::now();
    let bytes = match to_docx(&bytes) {
        Some(converted) => converted?.bytes,
        None => bytes,
    };
    took("converted", start);
    let start = Instant::now();
    let mut session = Session::open(&bytes, "")?;
    took(&format!("opened {} pages", session.pages().len()), start);
    let settle = |session: &mut Session, start: Instant| {
        if !session.pages().is_complete() {
            session.finish_pages();
            took("and all pages", start);
        }
    };
    settle(&mut session, start);
    println!("  {} pages", session.pages().len());
    let start = Instant::now();
    let found = session.matches("bold");
    took(&format!("found {} words", found.len()), start);
    for (place, found) in [
        ("start", found.first()),
        ("middle", found.get(found.len() / 2)),
        ("end", found.last()),
    ] {
        session.select(found.ok_or("nothing found")?);
        for (what, text) in [
            ("typed", "x"),
            ("typed again", "y"),
            ("added a paragraph", "z\n"),
        ] {
            let start = Instant::now();
            session.insert(text)?;
            took(&format!("{what} at the {place}"), start);
            settle(&mut session, start);
        }
        let start = Instant::now();
        session.undo()?;
        took("undid it", start);
        settle(&mut session, start);
    }
    // What an app asks for after every change.
    let start = Instant::now();
    drop((session.look(), session.comments(), session.caret()));
    took("looked at the caret and comments", start);
    let start = Instant::now();
    drop(session.changes());
    took("listed the changes", start);
    session.select_all();
    let start = Instant::now();
    session.toggle(Toggle::Bold)?;
    took("made all of it bold", start);
    settle(&mut session, start);
    let start = Instant::now();
    session.undo()?;
    took("undid it", start);
    settle(&mut session, start);
    let start = Instant::now();
    let bytes = save(session.snapshot())?;
    took(&format!("saved {} bytes", bytes.len()), start);
    println!("  {} pages", session.pages().len());
    Ok(())
}

fn sum(path: &str) -> Outcome {
    let drawn = cowork_office::docs::layout(&fs::read(path)?, path, PageSelection::ALL)?;
    let mut crc = crc32fast::Hasher::new();
    for page in &drawn.pages {
        crc.update(format!("{page:?}").as_bytes());
    }
    println!("{path}: {} pages, {:08x}", drawn.total, crc.finalize());
    Ok(())
}

fn main() -> Outcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["make", folder] => make(Path::new(folder), 2000),
        ["make", folder, pages] => make(Path::new(folder), pages.parse()?),
        ["sum", ref files @ ..] if !files.is_empty() => files.iter().try_for_each(|f| sum(f)),
        ["time", ref files @ ..] if !files.is_empty() => files.iter().try_for_each(|f| time(f)),
        _ => Err("Say `make <folder> [pages]`, `time <file>...`, or `sum <file>...`.".into()),
    }
}
