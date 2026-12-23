//! Fixtures for `blood/office_files`, see [`super`].

use std::io::{Cursor, Read as _, Write as _};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

use super::{expect, expect_json};
use crate::zip_guard;

// The three packages and their trees are private in their modules, so this loads their files once more.
#[path = "../docs"]
#[allow(dead_code, clippy::duplicate_mod)]
mod docs {
    #[path = "package.rs"]
    pub mod package;
    #[path = "shared.rs"]
    mod shared;
    #[path = "xml.rs"]
    pub mod xml;
}
#[path = "../sheets"]
#[allow(dead_code, clippy::duplicate_mod)]
mod sheets {
    #[path = "package.rs"]
    pub mod package;
    #[path = "packed.rs"]
    pub mod packed;
    #[path = "xml.rs"]
    pub mod xml;
}
#[path = "../slides"]
#[allow(dead_code, clippy::duplicate_mod)]
mod slides {
    #[path = "package.rs"]
    pub mod package;
    #[path = "xml.rs"]
    pub mod xml;
}

const AREA: &str = "office_files";

/// The value, or the error as `{"error": …}`.
fn outcome<T: Into<Value>>(made: Result<T, String>) -> Value {
    made.map_or_else(|e| json!({ "error": e }), Into::into)
}

#[test]
fn names() {
    let owners = [
        "",
        "word/document.xml",
        "/word/document.xml",
        "ppt/slides/slide1.xml",
        "a/../b/c.xml",
    ];
    let targets = [
        "media/a.png",
        "../media/a.png",
        "/xl/a.xml",
        "../../../x",
        "./b//c",
        "a\\b",
        "",
    ];
    let paths: Vec<Value> = owners
        .iter()
        .map(|owner| {
            let to = targets.map(|t| zip_guard::resolve_relationship_target(owner, t));
            json!({ "owner": owner, "list": zip_guard::relationship_part_path(owner), "to": to })
        })
        .collect();
    let entries = [
        "word/document.xml",
        "",
        "a\0b",
        "/a",
        "a\\b",
        "C:a",
        "a/../b",
        "..",
        "a..b",
        "folder/",
        "ü/日本.xml",
    ]
    .map(|name| {
        json!([
            name,
            outcome(zip_guard::validate_zip_entry_name(name).map(|()| true))
        ])
    });
    let spaces = [
        "",
        " a ",
        "a\n\t b",
        "a\u{a0}b\u{2003}\u{3000}c",
        "\u{200b}a",
        "\u{85}a\u{1f}b",
    ]
    .map(|text| [text.to_owned(), zip_guard::normalize_whitespace(text)]);
    let entities = [
        "a &amp;&lt;&gt;&quot;&apos;",
        "&#65;&#x42;&#x1F600;",
        "plain",
        "",
        "a&#10;b",
    ]
    .map(|text| [text.to_owned(), zip_guard::unescape_xml_str(text)]);
    let made = json!({
        "targets": targets, "paths": paths, "entries": entries, "spaces": spaces, "entities": entities,
    });
    expect_json(AREA, "names.json", &made);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\x02\0\0\0\x03";
const JPEG: &[u8] =
    b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xff\xc4\0\x02\xff\xc2\0\x0b\x08\0\x10\0\x20\x03";

#[test]
fn media() {
    let samples: [&[u8]; 12] = [
        PNG,
        JPEG,
        b"GIF89a\x05\0\x07\x01",
        b"GIF87a\x05\0\0\0",
        b"GIF80a\x05\0\x07\x01",
        b"RIFF0000WEBP",
        b"RIFF0000WAVE",
        b"BM",
        b"",
        b"\xff\xd8\xff\xe0\0\0",
        b"\xff\xd8\xff\xd9\0\0\0\0\0\0\0\0",
        b"\x89PNG\r\n\x1a\n\0",
    ];
    let names = [
        "a.png", "a.JPG", "a.jpeg", "a.svg", "a.webp", "a.mp3", "a.wav", "a.mp4", "a.emf", "a.wmf",
        "a.bmp", "a.gif", "a", "a.bin", "png",
    ];
    let made = json!({
        "bytes": samples.map(|b| json!({
            "bytes": b,
            "type": zip_guard::detect_media_mime(b, "a.xyz"),
            "size": docs::package::image_size(b).map(|s| [s.0, s.1]),
        })),
        "names": names.map(|name| [name.to_owned(), zip_guard::detect_media_mime(b"x", name)]),
    });
    expect_json(AREA, "media.json", &made);
}

fn zip_of(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in parts {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Archives that are refused, and some that aren't, for each of the three kinds of file.
#[test]
fn limits() {
    let zeros = vec![b'0'; 9 << 20];
    let cells = vec![b' '; 65 << 20];
    let mut cut = zip_of(&[("a.xml", b"<a/>")]);
    cut.truncate(cut.len() - 3);
    let mut changed = zip_of(&[("a.xml", b"<a>text that is packed</a>")]);
    let at = changed.windows(5).position(|w| w == b"a.xml").unwrap() + 5;
    changed[at + 4] ^= 1;
    let archives = [
        ("fine", zip_of(&[("a.xml", b"<a/>"), ("b/c.bin", PNG)])),
        ("folder", zip_of(&[("b/", b""), ("b/c.xml", b"<c/>")])),
        ("letters", zip_of(&[("ü/日本.xml", "<ü/>".as_bytes())])),
        ("traversal", zip_of(&[("../a.xml", b"<a/>")])),
        ("root", zip_of(&[("/a.xml", b"<a/>")])),
        ("drive", zip_of(&[("C:a.xml", b"<a/>")])),
        ("large-xml", zip_of(&[("a.xml", &zeros)])),
        (
            "large-cells",
            zip_of(&[("xl/worksheets/sheet1.xml", &cells)]),
        ),
        ("nothing", Vec::new()),
        ("no-archive", b"This is a text.".to_vec()),
        ("cut", cut),
        ("changed", changed),
        ("not-text", zip_of(&[("a.xml", b"<a>\xff</a>")])),
    ];
    let made: Vec<Value> = archives
        .iter()
        .map(|(name, bytes)| {
            expect(AREA, &format!("archives/{name}.zip"), bytes);
            type Open = for<'a> fn(&'a [u8]) -> Result<zip_guard::BoundedZipArchive<'a>, String>;
            let kinds: [Open; 3] = [
                zip_guard::open_bounded_zip,
                zip_guard::open_document_zip,
                zip_guard::open_workbook_zip,
            ];
            let of_kind = kinds.map(|open| {
                let mut archive = match open(bytes) {
                    Ok(archive) => archive,
                    Err(error) => return json!({ "error": error }),
                };
                let names = zip_guard::archive_file_names(&archive);
                let parts: Vec<Value> = names
                    .iter()
                    .map(|name| {
                        let bytes = zip_guard::read_zip_bytes(&mut archive, name);
                        json!([name, outcome(bytes.map(|b| crate::sha256_hex(&b)))])
                    })
                    .collect();
                json!({ "parts": parts })
            });
            json!({ "name": name, "kinds": of_kind })
        })
        .collect();
    expect_json(AREA, "limits.json", &made);
}

const DOCUMENT: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<!-- first --><w:document ",
    "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" ",
    "xmlns:rel='http://schemas.openxmlformats.org/officeDocument/2006/relationships' ",
    "xmlns:x=\"urn:unknown\"><w:body>\n  <w:p w:rsid = '1'  x:keep=\"a &amp; b\" ><w:pPr>",
    "<w:keepNext/><w:jc w:val=\"left\"></w:jc></w:pPr><w:r><w:t>One &lt;two&gt;</w:t></w:r>",
    "<x:odd><![CDATA[<raw>]]></x:odd></w:p><!-- between --><?note this?>",
    "<w:p><w:hyperlink rel:id=\"rId4\"><w:r><w:t xml:space=\"preserve\"> three </w:t></w:r>",
    "</w:hyperlink></w:p><w:sectPr/></w:body></w:document>\n",
);

/// What a tree of a document looks like after each kind of change.
#[test]
fn document_trees() {
    use docs::xml::{NodeId, Xml};
    type Edit = fn(&mut Xml, NodeId, NodeId);
    let find = |xml: &Xml, tag: &str| {
        let all = xml.descendants(xml.root());
        all.into_iter().find(|n| xml.is(*n, tag)).unwrap()
    };
    let other = Xml::parse(concat!(
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" ",
        "xmlns:y=\"urn:other\"><w:p><y:own y:a=\"1\"/><w:r/></w:p></w:document>"
    ))
    .unwrap();
    let edits: &[(&str, Edit)] = &[
        ("nothing", |_, _, _| {}),
        ("change an attribute", |x, _, p| {
            x.set_attr(p, "w:rsid", "2 < 3 & \"4\"")
        }),
        ("add an attribute", |x, _, p| x.set_attr(p, "w:new", "a\nb")),
        ("remove an attribute", |x, _, p| x.remove_attr(p, "rsid")),
        ("rename", |x, _, p| x.rename(p, "q")),
        ("take out", |x, _, p| x.detach(p)),
        ("unwrap", |x, _, p| x.unwrap(p)),
        ("wrap", |x, _, p| {
            let own = x.fragment("<w:ins w:id=\"1\"/>").unwrap();
            x.wrap(p, own);
        }),
        ("insert at the start", |x, body, _| {
            let own = x.fragment("<w:p><w:r><w:t>new</w:t></w:r></w:p>").unwrap();
            x.insert(body, 0, own);
        }),
        ("insert before and after", |x, _, p| {
            let own = x.fragment("<w:a/>").unwrap();
            x.insert_before(p, own);
            let own = x.fragment("<w:b/>").unwrap();
            x.insert_after(p, own);
        }),
        ("replace", |x, _, p| {
            let own = x.fragment("<w:p w:a=\"1\"/>").unwrap();
            x.replace(p, own);
        }),
        ("append a copy", |x, body, p| {
            let own = x.clone_subtree(p).unwrap();
            x.append(body, own);
        }),
        ("append a shallow copy", |x, body, p| {
            let own = x.clone_shallow(p).unwrap();
            x.append(body, own);
        }),
        ("fill an empty element", |x, body, _| {
            let section = x.child(body, "sectPr").unwrap();
            let own = x.fragment("<w:pgSz w:w=\"1\"/>").unwrap();
            x.append(section, own);
        }),
        ("put in order", |x, _, p| {
            let properties = x.child(p, "pPr").unwrap();
            for item in ["<w:spacing/>", "<w:jc w:val=\"right\"/>", "<w:pStyle/>"] {
                let own = x.fragment(item).unwrap();
                x.put(properties, own, &["pStyle", "keepNext", "spacing", "jc"]);
            }
        }),
        ("make sure of a first child", |x, body, _| {
            for p in x.all(body, "p").collect::<Vec<_>>() {
                x.ensure_first(p, "pPr").unwrap();
            }
        }),
        ("remove all", |x, body, _| x.remove_all(body, "p")),
        ("change a relation", |x, body, _| {
            for (node, key, _) in x.relations(body) {
                x.change_attr(node, &key, "rId9");
            }
        }),
    ];
    let mut made: Vec<Value> = edits
        .iter()
        .map(|(name, edit)| {
            let mut xml = Xml::parse(DOCUMENT).unwrap();
            let (body, p) = (find(&xml, "body"), find(&xml, "p"));
            edit(&mut xml, body, p);
            json!([name, xml.write().unwrap()])
        })
        .collect();
    for (name, text) in [
        ("set a text", "new"),
        ("set a text with spaces", " a  b "),
        ("set a text with signs", "<&>\"'"),
        ("set no text", ""),
    ] {
        let mut xml = Xml::parse(DOCUMENT).unwrap();
        let node = find(&xml, "t");
        xml.set_text(node, text);
        made.push(json!([name, xml.write().unwrap()]));
    }
    let mut xml = Xml::parse(DOCUMENT).unwrap();
    let body = find(&xml, "body");
    let copy = xml
        .import(&other, other.child(other.root(), "p").unwrap())
        .unwrap();
    xml.append(body, copy);
    made.push(json!(["import", xml.write().unwrap()]));

    let xml = Xml::parse(DOCUMENT).unwrap();
    let nodes: Vec<Value> = xml
        .descendants(xml.root())
        .into_iter()
        .map(|n| {
            let attrs: Vec<Value> = xml.attrs(n).map(|(k, v)| json!([k, v])).collect();
            json!({ "tag": xml.tag(n), "attrs": attrs, "text": xml.text(n), "outer": xml.outer(n) })
        })
        .collect();
    let made = json!({ "source": DOCUMENT, "edits": made, "nodes": nodes });
    expect_json(AREA, "document-trees.json", &made);
}

const SHEET: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<x:worksheet xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" ",
    "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
    "<x:sheetPr codeName=\"A\"/><x:sheetData><x:row r=\"1\"><x:c r=\"A1\" t=\"str\" on=\"1\" off=\"false\">",
    "<x:v>a &amp; b</x:v></x:c><x:c r=\"B1\"><x:v>1.5</x:v></x:c></x:row></x:sheetData>",
    "<x:pageMargins left=\"0.7\"/><x:drawing r:id=\"rId1\"/></x:worksheet>",
);
const ORDER: [&str; 6] = [
    "sheetPr",
    "dimension",
    "sheetData",
    "hyperlinks",
    "pageMargins",
    "drawing",
];

#[test]
fn sheet_trees() {
    use sheets::xml::{Document, Element};
    type Edit = fn(&mut Element);
    let edits: &[(&str, Edit)] = &[
        ("nothing", |_| {}),
        ("insert in order", |e| {
            e.insert_ordered(Element::new("x:hyperlinks").with("a", "<\"&'>"), &ORDER);
            e.insert_ordered(Element::new("x:dimension").with("ref", "A1"), &ORDER);
        }),
        ("make sure", |e| {
            e.ensure_ordered("hyperlinks", &ORDER).set_attr("b", "2");
            e.ensure_ordered("pageMargins", &ORDER)
                .set_attr("left", "1");
        }),
        ("change", |e| {
            let row = e.child_mut("sheetData").unwrap().child_mut("row").unwrap();
            row.set_attr("r", "2");
            row.set_attr("ht", "3");
            let cell = row.child_mut("c").unwrap();
            cell.remove_attr("t");
            cell.child_mut("v").unwrap().set_text(" <new> ");
        }),
        ("remove", |e| {
            e.remove_all("pageMargins");
            e.child_mut("sheetData").unwrap().remove_all("row");
        }),
    ];
    let edits: Vec<Value> = edits
        .iter()
        .map(|(name, edit)| {
            let mut doc = Document::parse(SHEET).unwrap();
            edit(&mut doc.root);
            json!([name, doc.to_xml()])
        })
        .collect();
    let doc = Document::parse(SHEET).unwrap();
    let mut nodes = Vec::new();
    doc.root.walk(&mut |e| {
        nodes.push(json!({
            "local": e.local(), "text": e.text(), "r": e.attr("r"), "id": e.rel_id("id"),
            "left": e.number("left"), "row": e.index("r"),
            "flags": [e.flag("on", false), e.flag("off", true), e.flag("none", true)],
        }));
    });
    let made = json!({ "source": SHEET, "edits": edits, "nodes": nodes });
    expect_json(AREA, "sheet-trees.json", &made);
}

const SLIDE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
    "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld name=\"One\">",
    "<p:spTree><p:sp><p:txBody><a:bodyPr wrap=\"none\"/><a:p><a:r><a:t>Text</a:t></a:r></a:p>",
    "</p:txBody></p:sp></p:spTree></p:cSld><p:clrMapOvr/></p:sld>",
);

#[test]
fn slide_trees() {
    use slides::xml::{Element, XmlDoc, snippet};
    type Edit = fn(&mut Element);
    let edits: &[(&str, Edit)] = &[
        ("nothing", |_| {}),
        ("insert after", |e| {
            e.insert_after(&["cSld", "clrMapOvr"], Element::new("p:transition"));
            e.insert_after(&["none"], Element::new("p:first"));
        }),
        ("make sure", |e| {
            e.ensure("p:timing", &["cSld", "clrMapOvr", "transition"])
                .set("a", "1");
            e.ensure("p:cSld", &[]).set("name", "Two & <three>");
        }),
        ("change", |e| {
            let body = e.path_mut(&["cSld", "spTree", "sp", "txBody"]).unwrap();
            body.child_mut("bodyPr").unwrap().unset("wrap");
            body.path_mut(&["p", "r", "t"])
                .unwrap()
                .set_text("a\tb & \"c\"");
            body.push(snippet("<a:p><a:endParaRPr lang=\"de\"/></a:p>").unwrap());
        }),
        ("remove", |e| {
            e.remove_any(&["clrMapOvr", "none"]);
            e.child_mut("cSld").unwrap().remove("spTree");
        }),
    ];
    let edits: Vec<Value> = edits
        .iter()
        .map(|(name, edit)| {
            let mut doc = XmlDoc::parse(SLIDE).unwrap();
            edit(&mut doc.root);
            json!([name, doc.to_xml()])
        })
        .collect();
    let made = json!({ "source": SLIDE, "edits": edits });
    expect_json(AREA, "slide-trees.json", &made);
}

const TYPES: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
    "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
    "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    "<Override PartName=\"/main/a.xml\" ContentType=\"type/a\"/>",
    "<Override PartName=\"/main/b.xml\" ContentType=\"type/b\"/></Types>",
);
const RELATIONS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/a.png\"/>",
    "<Relationship Id=\"rId3\" Type=\"http://purl.oclc.org/ooxml/officeDocument/relationships/slide\" Target=\"/main/b.xml\"/>",
    "<Relationship Id=\"rId7\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"https://example.com/?a=1&amp;b=2\" TargetMode=\"External\"/>",
    "</Relationships>",
);

fn package() -> Vec<u8> {
    zip_of(&[
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("main/a.xml", b"<a/>"),
        ("main/_rels/a.xml.rels", RELATIONS.as_bytes()),
        ("main/b.xml", b"<b/>"),
        ("media/a.png", PNG),
    ])
}

/// The parts of a file in their order.
fn contents(bytes: &[u8]) -> Value {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let parts: Vec<Value> = (0..archive.len())
        .map(|i| {
            let mut entry = archive.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            match String::from_utf8(content) {
                Ok(text) => json!([name, text]),
                Err(e) => json!([name, crate::sha256_hex(e.as_bytes())]),
            }
        })
        .collect();
    parts.into()
}

/// Returns the ids of the new relations.
fn change_workbook(book: &mut sheets::package::Package<'_>) -> [String; 3] {
    let owner = "main/a.xml";
    let ids = [
        book.add_relationship(owner, "image", "media/a.png")
            .unwrap(),
        book.add_external_link(owner, "hyperlink", "https://example.com")
            .unwrap(),
        book.add_place_link(owner, "hyperlink", "#Data!A1").unwrap(),
    ];
    book.add_part("main/table1.xml", "type/table", "<t/>")
        .unwrap();
    book.remove_relationship(owner, "rId3").unwrap();
    let own = [("rId1".to_owned(), "media/own.png".to_owned())].into();
    book.copy_relationships(owner, "main/copy.xml", &own)
        .unwrap();
    ids
}

/// The same changes to a file with each of the three packages.
#[test]
fn packages() {
    let source = package();
    expect(AREA, "package.zip", &source);
    let owner = "main/a.xml";

    let mut doc = docs::package::Package::open(&source).unwrap();
    let relations: Vec<Value> = doc
        .rels(owner)
        .iter()
        .map(|r| json!([r.id, r.kind, r.target, r.external]))
        .collect();
    let ids = [
        doc.relate(owner, "image", "media/a.png", false).unwrap(),
        doc.relate(owner, "image", "media/b.png", false).unwrap(),
        doc.relate(owner, "hyperlink", "https://example.com/<x>", true)
            .unwrap(),
        doc.relate("main/b.xml", "commentsExtended", "main/c.xml", false)
            .unwrap(),
    ];
    doc.add_part("main/c.xml", "type/c", "<c/>").unwrap();
    let image = doc.add_image(PNG).unwrap();
    doc.set_type("main/a.xml", "type/new").unwrap();
    let gone = doc.unrelate(owner, &["slide"]).unwrap();
    doc.remove("main/b.xml").unwrap();
    let from = docs::package::Package::open(&source).unwrap();
    let copied = doc.import(&from, "main/a.xml").unwrap();
    let document = json!({
        "relations": relations, "ids": ids, "image": image, "gone": gone, "copied": copied,
        "type": doc.type_of("main/a.xml"), "free": doc.free_name("main/header"),
        "saved": contents(&doc.save().unwrap()),
    });

    let mut book = sheets::package::Package::open(&source).unwrap();
    let relations: Vec<Value> = book
        .relationships(owner)
        .unwrap()
        .into_iter()
        .map(|r| json!([r.id, r.full_kind, r.target, r.external]))
        .collect();
    let ids = change_workbook(&mut book);
    let types = ["main/a.xml", "main/A.XML", "x.XML", "x.bin"];
    let types = types.map(|p| book.content_type(p).unwrap());
    let workbook = json!({
        "relations": relations, "ids": ids,
        "types": types,
        "free": book.free_name("main/table", "xml"),
        "saved": contents(&book.save().unwrap()),
    });

    let mut deck = slides::package::Package::open(&source).unwrap();
    let relations: Vec<Value> = deck
        .rels(owner)
        .into_iter()
        .map(|r| json!([r.id, r.kind, r.target, r.external]))
        .collect();
    let ids = [
        deck.relate(owner, "image", "media/a.png").unwrap(),
        deck.relate(owner, "image", "main/b.xml").unwrap(),
        deck.relate_external(owner, "hyperlink", "https://example.com")
            .unwrap(),
    ];
    deck.put_bytes("main/slide1.xml", b"<s/>".to_vec());
    deck.set_content_type("main/slide1.xml", "type/slide")
        .unwrap();
    deck.set_default_type("png", "image/png").unwrap();
    deck.unrelate(owner, "rId7").unwrap();
    let is_linked = [deck.is_linked("main/b.xml"), deck.is_linked("main/a.xml")];
    deck.delete("main/b.xml").unwrap();
    let presentation = json!({
        "relations": relations, "ids": ids, "isLinked": is_linked,
        "related": [deck.related(owner, "image"), deck.related(owner, "slide")],
        "free": deck.free_name("main/slide", "xml"),
        "saved": contents(&deck.save().unwrap()),
    });
    let missing = json!([
        outcome(deck.bytes("nothing.xml").map(|_| true)),
        outcome(docs::package::Package::open(b"x").map(|_| true)),
    ]);
    expect_json(
        AREA,
        "packages.json",
        &json!({ "document": document, "workbook": workbook, "presentation": presentation, "errors": missing }),
    );
}

type Compound = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Steps of 100 nanoseconds since 1601.
fn file_time(time: SystemTime) -> u64 {
    const EPOCH: u64 = 116_444_736_000_000_000;
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => EPOCH + (after.as_nanos() / 100) as u64,
        Err(before) => EPOCH - (before.duration().as_nanos() / 100) as u64,
    }
}

/// Everything that a compound file says and holds, or None when some of it can't be read.
fn compound_contents(file: &mut Compound) -> Option<Vec<Value>> {
    let entries: Vec<cfb::Entry> = file.walk().collect();
    let read = |e: cfb::Entry| {
        let mut hash = None;
        if e.is_stream() {
            let mut content = Vec::new();
            let mut stream = file.open_stream(e.path()).ok()?;
            stream.read_to_end(&mut content).ok()?;
            hash = Some(crate::sha256_hex(&content)[..16].to_owned());
        }
        let path = e.path().to_str()?.trim_start_matches('/').to_owned();
        let clsid: String = e.clsid().to_bytes_le().map(|b| format!("{b:02x}")).concat();
        Some(json!([
            path,
            hash,
            clsid,
            e.state_bits(),
            file_time(e.created()).to_string(),
            file_time(e.modified()).to_string(),
        ]))
    };
    entries.into_iter().map(read).collect()
}

fn compound(version: cfb::Version) -> Vec<u8> {
    let mut file = Compound::create_with_version(version, Cursor::new(Vec::new())).unwrap();
    let time = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for path in ["/VBA", "/Form", "/Form/f", "/old"] {
        file.create_storage(path).unwrap();
        file.set_created_time(path, time).unwrap();
        file.set_modified_time(path, time).unwrap();
    }
    file.set_modified_time("/", time).unwrap();
    let class = uuid::Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
    file.set_storage_clsid("/Form", class).unwrap();
    let mut put = |path: &str, size: usize| {
        let content: Vec<u8> = (0..size).map(|i| (i * 7 % 251) as u8).collect();
        file.create_stream(path)
            .unwrap()
            .write_all(&content)
            .unwrap();
    };
    put("/VBA/dir", 100);
    put("/VBA/Straße", 65);
    put("/VBA/ÿ", 1);
    put("/VBA/ǆ", 2);
    put("/VBA/µ", 3);
    put("/VBA/😀", 4);
    put("/VBA/Zz", 5);
    put("/VBA/za", 6);
    put("/old/gone", 5000);
    put("/PROJECT", 4095);
    put("/\u{1}CompObj", 0);
    put("/Form/f/o", 4096);
    put("/VBA/dir", 200);
    file.remove_storage_all("/old").unwrap();
    file.set_state_bits("/VBA/dir", 77).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

#[test]
fn compound_files() {
    let mut made = Vec::new();
    for (name, version) in [("small", cfb::Version::V3), ("large", cfb::Version::V4)] {
        let bytes = compound(version);
        expect(AREA, &format!("compound-{name}.bin"), &bytes);
        let mut file = Compound::open(Cursor::new(bytes)).unwrap();
        let all = compound_contents(&mut file).unwrap();
        made.push(json!([format!("interop/{AREA}/compound-{name}.bin"), all]));
    }
    for name in [
        "macros.xls",
        "workbook.xls",
        "macros.doc",
        "made-by-textutil.doc",
        "macros.ppt",
        "deck.ppt",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        // One of them has something that this crate refuses.
        let made_of = |mut file: Compound| compound_contents(&mut file);
        let file = Compound::open(Cursor::new(std::fs::read(path).unwrap()));
        let all = file.map(made_of).map_err(|e| e.to_string());
        made.push(json!([name, outcome(all.map(|a| json!(a)))]));
    }
    expect_json(AREA, "compound.json", &made);
}

fn made_by_blood(name: &str) -> Vec<u8> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(AREA)
        .join("made-by-blood");
    std::fs::read(folder.join(name)).unwrap()
}

/// `interop_tests.blood` makes these files.
#[test]
fn files_made_by_blood() {
    for (name, version) in [("small", cfb::Version::V3), ("large", cfb::Version::V4)] {
        let name = format!("compound-{name}.bin");
        let bytes = Cursor::new(made_by_blood(&name));
        let mut file = Compound::open_strict(bytes).unwrap();
        assert_eq!(file.version(), version);
        let mut own = Compound::open(Cursor::new(compound(version))).unwrap();
        assert_eq!(compound_contents(&mut file), compound_contents(&mut own));
        // It can be changed too.
        file.create_storage("/new").unwrap();
        for path in ["/new/stream", "/VBA/dir"] {
            let mut stream = file.create_stream(path).unwrap();
            stream.write_all(&[1; 5000]).unwrap();
        }
        file.remove_stream("/PROJECT").unwrap();
        file.flush().unwrap();
        let mut again = Compound::open_strict(file.into_inner()).unwrap();
        assert!(again.exists("/new/stream") && compound_contents(&mut again).is_some());
    }
    // `cfb` refuses the original, whose mini stream has a mistake.
    let bytes = Cursor::new(made_by_blood("made-by-textutil.doc"));
    let mut file = Compound::open_strict(bytes).unwrap();
    assert!(file.is_stream("/WordDocument") && compound_contents(&mut file).is_some());

    let source = package();
    let mut book = sheets::package::Package::open(&source).unwrap();
    change_workbook(&mut book);
    let saved = book.save().unwrap();
    assert_eq!(contents(&made_by_blood("package.zip")), contents(&saved));
}

/// What is left of a compound file after one of its bytes changed.
#[test]
fn damaged_compound_files() {
    let source = compound(cfb::Version::V3);
    // How many bytes in a row leave the same.
    let mut made: Vec<(usize, Option<String>)> = Vec::new();
    for i in 0..source.len() {
        let mut bytes = source.clone();
        bytes[i] ^= 0xff;
        let file = Compound::open(Cursor::new(bytes)).ok();
        let all = file.and_then(|mut f| compound_contents(&mut f));
        let left = all.map(|all| {
            let mut lines: Vec<String> = all.iter().map(Value::to_string).collect();
            lines.sort();
            crate::sha256_hex(lines.join("\n").as_bytes())[..8].to_owned()
        });
        match made.last_mut() {
            Some((count, last)) if *last == left => *count += 1,
            _ => made.push((1, left)),
        }
    }
    expect(AREA, "compound-damaged.json", json!(made).to_string());
}
