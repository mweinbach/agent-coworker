//! Parts that only some files have: numbered lists, sounds, embedded objects, title masters, colors
//! of a single slide, and pictures from a Mac.

use std::io::Write as _;

use super::*;

fn packed(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    out.write_all(data).unwrap();
    out.finish().unwrap()
}

#[test]
fn numbered_lists_keep_their_numbers() {
    // One paragraph with a bullet.
    let mut style = longs(&[7]);
    style.extend([0, 0]);
    style.extend(longs(&[1]));
    style.extend(shorts(&[1]));
    style.extend(longs(&[7, 0]));
    // What later versions add: it is numbered, as "1.", from 2 on.
    let mut newer = longs(&[0x300_0000]);
    newer.extend(shorts(&[1, 3, 2]));
    newer.extend(longs(&[0, 0]));
    let list = Shape::new(202, 0x801, [576, 576, 3_000, 1_152])
        .holds(extension("___PPT9", &[atom(4012, &newer)]))
        .says(text(4, "Second", &style));
    let (deck, _) = open(&shapes(&[list.write()]));
    let xml = source(&deck, "ppt/slides/slide1.xml");
    assert!(
        xml.contains(r#"<a:buAutoNum type="arabicPeriod" startAt="2"/>"#),
        "{xml}"
    );
}

/// A shape with a picture that stands for an object of the file.
fn stand_in(id: u32, object: u32) -> Shape {
    Shape::new(75, id, [100, 100, 700, 700])
        .with(&[(0x4104, 1)])
        .holds(atom(3009, &longs(&[object])))
}

#[test]
fn a_sound_on_a_slide_can_be_played() {
    let sound = list(
        4111,
        &[atom(4100, &longs(&[1, 0])), atom(4115, &longs(&[1, 1_000]))],
    );
    // A click plays it, and it also starts by itself.
    let shape = stand_in(0x801, 1)
        .holds(click(0, 6, 0, 0xff))
        .holds(motion::info([0x104, 0], 1, [0, 0, 0, 0], 0));
    let mut made = shapes(&[shape.write()]);
    made.pictures = pictures();
    made.extra = vec![
        motion::sounds(),
        list(1033, &[atom(1034, &longs(&[2])), sound]),
    ];
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    let xml = source(&deck, "ppt/slides/slide1.xml");
    for part in [
        r#"action="ppaction://media""#,
        "<a:wavAudioFile r:embed=",
        r#"<p:cmd type="call" cmd="playFrom(0.0)">"#,
        r#"<p:audio><p:cMediaNode vol="80000">"#,
    ] {
        assert!(xml.contains(part), "{part}\n{xml}");
    }
    let wave = deck.package.bytes("ppt/media/audio1.wav").unwrap();
    assert!(wave.starts_with(b"RIFF"));
    // The player finds the sound, and starts it.
    let motion = deck.motion("ppt/slides/slide1.xml").unwrap();
    let kinds: Vec<_> = motion.timeline.effects().map(|e| e.class.name()).collect();
    assert_eq!(kinds, ["media"]);
    let spots = crate::slides::Slides::of(deck).unwrap().media(0);
    assert!(spots.len() == 1 && !spots[0].is_video, "{spots:?}");
    assert_eq!(motion.media.len(), 1);
}

#[test]
fn embedded_objects_keep_their_file() {
    let mut inner = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    let mut book = inner.create_stream("/Workbook").unwrap();
    book.write_all(b"cells").unwrap();
    drop(book);
    let inner = inner.into_inner().into_inner();
    let mut stored = longs(&[inner.len() as u32]);
    stored.extend(packed(&inner));
    let object = list(
        4044,
        &[
            atom(4045, &longs(&[0, 0])),
            atom(4035, &longs(&[1, 0, 1, 3, 100, 0])),
            string(1, "Worksheet"),
            string(2, "Excel.Sheet.8"),
        ],
    );
    let mut made = shapes(&[stand_in(0x801, 1).write(), stand_in(0x802, 9).write()]);
    made.pictures = pictures();
    made.objects = vec![atom_of(4113, 1, &stored)];
    made.extra = vec![list(1033, &[atom(1034, &longs(&[2])), object])];
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    let kept = deck.package.bytes("ppt/embeddings/oleObject1.bin").unwrap();
    assert_eq!(*kept, *inner);
    let xml = source(&deck, "ppt/slides/slide1.xml");
    assert!(xml.contains(r#"progId="Excel.Sheet.8""#), "{xml}");
    // The second shape names an object that is not there, and stays a picture.
    assert_eq!(xml.matches("<p:graphicFrame>").count(), 1, "{xml}");
}

#[test]
fn title_masters_and_own_colors_come_along() {
    let title = Shape::new(1, 0xc02, [500, 1_300, 5_200, 2_200])
        .place(0, 3)
        .says(text(6, "Click to edit Master title style", &[]));
    let band = Shape::new(1, 0xc03, [0, 0, 5_760, 300]).with(&[(0x181, 0x800_0004)]);
    let mut made = file(Vec::new());
    made.masters.push(Page {
        number: 0x8000_0001,
        record: list(
            1006,
            &[
                slide_atom(2, 0x8000_0000, 0, 6),
                drawing(&[], &[title.write(), band.write()]),
                colors(PLAIN_COLORS),
            ],
        ),
        outline: Vec::new(),
    });
    let mut dark = PLAIN_COLORS;
    dark[..2].copy_from_slice(&[0x000040, 0xffffff]);
    let shown = Shape::new(1, 0x802, [500, 1_300, 5_200, 2_200])
        .flagged(0x20)
        .with(&[(0x301, 0xc02)])
        .place(0, 15)
        .says(vec![atom(3998, &longs(&[0]))]);
    made.slides.push(Page {
        number: 256,
        record: list(
            1006,
            &[
                // It takes the shapes and the background, but not the colors.
                slide_atom(0, 0x8000_0001, 0, 5),
                drawing(&[], &[shown.write()]),
                colors(dark),
            ],
        ),
        outline: text(6, "Welcome", &[]),
    });
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    let read = slide(&deck, 1);
    assert_eq!(read["layout"], "Title Slide");
    assert_eq!(read["shapes"][0]["text"], "Welcome");
    assert_eq!(read["background"], "#000040");
    let parts = deck.package.part_names();
    let layouts = parts
        .iter()
        .filter(|n| n.starts_with("ppt/slideLayouts/slideLayout"));
    let bands = layouts.filter(|n| source(&deck, n).contains(r#"cx="9144000" cy="476250""#));
    assert_eq!(bands.count(), 1);
}

#[test]
fn pictures_from_a_mac_are_drawn() {
    // A black box that fills its picture of 20 by 10.
    let mut drawn: Vec<u8> = [0_i16, 0, 0, 10, 20, 0x11, 0x2ff, 0x31, 0, 0, 10, 20, 0xff]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    let blip = |drawn: &[u8]| {
        let data = packed(drawn);
        let mut out = vec![3; 16];
        out.extend(longs(&[drawn.len() as u32, 0, 0, 20, 10, 254_000, 127_000]));
        out.extend(longs(&[data.len() as u32]));
        out.extend([0, 0xfe]);
        out.extend(data);
        atom_of(0xf01c, 0x542, &out)
    };
    let mut made = shapes(&[picture(0x801, 1), picture(0x802, 2)]);
    made.pictures = vec![blip(&drawn)];
    drawn.truncate(12);
    made.pictures.push(blip(&drawn));
    let (deck, _) = open(&made);
    let png = deck.package.bytes("ppt/media/image1.png").unwrap();
    let image = crate::render::image::ImageData::decode(&png).unwrap();
    assert_eq!(image.width, image.height * 2);
    assert_eq!(image.rgba[..4], [0, 0, 0, 0xff]);
    // One that cannot be drawn is kept as it is.
    assert_eq!(
        *deck.package.bytes("ppt/media/image2.pict").unwrap(),
        *drawn
    );
}
