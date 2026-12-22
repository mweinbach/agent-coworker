//! Writes small PowerPoint 97-2003 files, byte for byte as [MS-PPT] and [MS-ODRAW] describe them.

use std::io::{Cursor, Write as _};

pub fn record(version: u16, instance: u16, kind: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 8);
    out.extend((instance << 4 | version).to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

pub fn atom(kind: u16, data: &[u8]) -> Vec<u8> {
    record(0, 0, kind, data)
}

pub fn atom_of(kind: u16, instance: u16, data: &[u8]) -> Vec<u8> {
    record(0, instance, kind, data)
}

pub fn list(kind: u16, items: &[Vec<u8>]) -> Vec<u8> {
    record(0xf, 0, kind, &items.concat())
}

pub fn list_of(kind: u16, instance: u16, items: &[Vec<u8>]) -> Vec<u8> {
    record(0xf, instance, kind, &items.concat())
}

pub fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

pub fn string(instance: u16, text: &str) -> Vec<u8> {
    atom_of(4026, instance, &wide(text))
}

pub fn longs(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn shorts(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Settings under a name of their own, such as `___PPT9`.
pub fn extension(name: &str, items: &[Vec<u8>]) -> Vec<u8> {
    list(
        5000,
        &[list(5002, &[string(0, name), atom(5003, &items.concat())])],
    )
}

/// A text with its kind, and its style records after it.
pub fn text(kind: u32, words: &str, style: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![atom(3999, &longs(&[kind])), atom(4000, &wide(words))];
    if !style.is_empty() {
        out.push(atom(4001, style));
    }
    out
}

#[derive(Clone, Default)]
pub struct Shape {
    pub kind: u16,
    pub id: u32,
    /// Left, top, right, and bottom in 576ths of an inch.
    pub area: [i16; 4],
    pub flags: u32,
    pub props: Vec<(u16, u32)>,
    pub lists: Vec<(u16, Vec<u8>)>,
    pub client: Vec<Vec<u8>>,
    pub text: Vec<Vec<u8>>,
    pub is_member: bool,
}

impl Shape {
    pub fn new(kind: u16, id: u32, area: [i16; 4]) -> Self {
        Self {
            kind,
            id,
            area,
            flags: 0xa00,
            ..Self::default()
        }
    }

    pub fn with(mut self, props: &[(u16, u32)]) -> Self {
        self.props.extend(props);
        self
    }

    pub fn with_list(mut self, id: u16, data: Vec<u8>) -> Self {
        self.lists.push((id, data));
        self
    }

    pub fn flagged(mut self, flags: u32) -> Self {
        self.flags |= flags;
        self
    }

    pub fn says(mut self, text: Vec<Vec<u8>>) -> Self {
        self.text = text;
        self
    }

    pub fn holds(mut self, client: Vec<u8>) -> Self {
        self.client.push(client);
        self
    }

    /// Makes the shape a placeholder of a kind, at a position on the slide.
    pub fn place(self, position: u32, kind: u8) -> Self {
        let mut data = longs(&[position]);
        data.extend([kind, 0, 0, 0]);
        self.holds(atom(3011, &data))
    }

    fn options(&self) -> Vec<u8> {
        let mut entries: Vec<(u16, u32, &[u8])> = self
            .props
            .iter()
            .map(|(id, v)| (*id, *v, &[][..]))
            .collect();
        for (id, data) in &self.lists {
            entries.push((id | 0x8000, data.len() as u32, data));
        }
        entries.sort_by_key(|e| e.0 & 0x3fff);
        let mut out = Vec::new();
        for (id, value, _) in &entries {
            out.extend(id.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        entries.iter().for_each(|e| out.extend(e.2));
        record(3, entries.len() as u16, 0xf00b, &out)
    }

    pub fn write(&self) -> Vec<u8> {
        let mut items = vec![record(2, self.kind, 0xf00a, &longs(&[self.id, self.flags]))];
        if !self.props.is_empty() || !self.lists.is_empty() {
            items.push(self.options());
        }
        let [left, top, right, bottom] = self.area;
        items.push(if self.is_member {
            atom(
                0xf00f,
                &longs(&[left, top, right, bottom].map(|v| v as u32)),
            )
        } else {
            atom(0xf010, &shorts(&[top, left, right, bottom]))
        });
        if !self.client.is_empty() {
            items.push(list(0xf011, &self.client));
        }
        if !self.text.is_empty() {
            items.push(record(0xf, 0, 0xf00d, &self.text.concat()));
        }
        list(0xf004, &items)
    }
}

/// A group of shapes. Its members use the group's own area as their space.
pub fn group(head: &Shape, members: &[Vec<u8>]) -> Vec<u8> {
    let [left, top, right, bottom] = head.area;
    let mut first = head.write();
    let space = record(
        1,
        0,
        0xf009,
        &longs(&[left, top, right, bottom].map(|v| v as u32)),
    );
    first.splice(8..8, space.iter().copied());
    let length = (first.len() - 8) as u32;
    first[4..8].copy_from_slice(&length.to_le_bytes());
    let mut items = vec![first];
    items.extend(members.iter().cloned());
    list(0xf003, &items)
}

/// The drawing of a slide: its background and shapes.
pub fn drawing(background: &[(u16, u32)], shapes: &[Vec<u8>]) -> Vec<u8> {
    drawing_with(background, shapes, &[])
}

/// The same with connectors. Each rule names the first shape, the second one, and the connector,
/// then the places on both.
pub fn drawing_with(background: &[(u16, u32)], shapes: &[Vec<u8>], rules: &[[u32; 5]]) -> Vec<u8> {
    let head = list(
        0xf004,
        &[
            record(1, 0, 0xf009, &longs(&[0; 4])),
            record(2, 0, 0xf00a, &longs(&[0x400, 5])),
        ],
    );
    let back = Shape {
        kind: 1,
        id: 0x401,
        flags: 0xc00,
        ..Shape::default()
    }
    .with(background);
    let mut items = vec![head];
    items.extend(shapes.iter().cloned());
    let mut parts = vec![
        record(0, 1, 0xf008, &longs(&[shapes.len() as u32 + 2, 0x4ff])),
        list(0xf003, &items),
        back.write(),
    ];
    if !rules.is_empty() {
        let rules: Vec<Vec<u8>> = rules
            .iter()
            .enumerate()
            .map(|(i, [a, b, connector, x, y])| {
                let data = longs(&[i as u32 * 2 + 2, *a, *b, *connector, *x, *y]);
                record(1, 0, 0xf012, &data)
            })
            .collect();
        parts.push(list(0xf005, &rules));
    }
    list(1036, &[list(0xf002, &parts)])
}

pub fn colors(scheme: [u32; 8]) -> Vec<u8> {
    let bytes: Vec<u8> = scheme
        .iter()
        .flat_map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8, 0])
        .collect();
    atom_of(2032, 1, &bytes)
}

/// The first atom of a slide or master.
pub fn slide_atom(arrangement: u32, master: u32, notes: u32, flags: u16) -> Vec<u8> {
    let mut data = longs(&[arrangement, 0, 0, master, notes]);
    data.extend(flags.to_le_bytes());
    data.extend([0; 2]);
    record(2, 0, 1007, &data)
}

pub struct Page {
    pub number: u32,
    pub record: Vec<u8>,
    /// Texts that the outline keeps for the slide.
    pub outline: Vec<Vec<u8>>,
}

/// The parts of a file. `write` puts them together.
pub struct File {
    pub size: (u32, u32),
    pub first_number: u16,
    pub masters: Vec<Page>,
    pub slides: Vec<Page>,
    pub notes: Vec<Page>,
    pub notes_master: Option<Vec<u8>>,
    /// More children of the document.
    pub extra: Vec<Vec<u8>>,
    /// Objects that the document names by number, from 100.
    pub objects: Vec<Vec<u8>>,
    pub pictures: Vec<Vec<u8>>,
    pub fonts: Vec<&'static str>,
    /// More of the text environment.
    pub environment: Vec<Vec<u8>>,
    pub streams: Vec<(&'static str, Vec<u8>)>,
    pub is_encrypted: bool,
    /// The object with the macros.
    pub macros: Option<Vec<u8>>,
}

impl Default for File {
    fn default() -> Self {
        Self {
            size: (5_760, 4_320),
            first_number: 1,
            masters: Vec::new(),
            slides: Vec::new(),
            notes: Vec::new(),
            notes_master: None,
            extra: Vec::new(),
            objects: Vec::new(),
            pictures: Vec::new(),
            fonts: vec!["Arial", "Georgia"],
            environment: Vec::new(),
            streams: Vec::new(),
            is_encrypted: false,
            macros: None,
        }
    }
}

impl File {
    fn list(instance: u16, pages: &[Page], first: u32) -> Vec<u8> {
        let mut items = Vec::new();
        for (i, page) in pages.iter().enumerate() {
            items.push(atom(
                1011,
                &longs(&[
                    first + i as u32,
                    4,
                    page.outline.len() as u32,
                    page.number,
                    0,
                ]),
            ));
            items.extend(page.outline.iter().cloned());
        }
        list_of(4080, instance, &items)
    }

    /// The store of pictures, and the stream that they are in.
    fn store(&self) -> (Vec<u8>, Vec<u8>) {
        let (mut entries, mut stream) = (Vec::new(), Vec::new());
        for picture in &self.pictures {
            let mut data = vec![6, 6];
            data.extend([0; 16]);
            data.extend(0xff_u16.to_le_bytes());
            data.extend(longs(&[picture.len() as u32, 1, stream.len() as u32, 0]));
            entries.push(record(2, 6, 0xf007, &data));
            stream.extend(picture);
        }
        (list_of(0xf001, entries.len() as u16, &entries), stream)
    }

    fn document(&self, store: Vec<u8>) -> Vec<u8> {
        let mut head = longs(&[self.size.0, self.size.1, 4_320, 5_760, 5, 10]);
        let notes = if self.notes_master.is_some() { 900 } else { 0 };
        head.extend(longs(&[notes, 0]));
        head.extend(self.first_number.to_le_bytes());
        head.extend([0, 0, 0, 0, 0, 1]);
        let fonts: Vec<Vec<u8>> = self
            .fonts
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mut data = wide(name);
                data.resize(68, 0);
                atom_of(4023, i as u16, &data)
            })
            .collect();
        // One range of shape numbers for each drawing.
        let count = (self.masters.len() + self.slides.len() + self.notes.len()) as u32;
        let mut drawings = longs(&[0x400 * (count + 1), count + 1, 0x100 * count, count]);
        for drawing in 1..=count {
            drawings.extend(longs(&[drawing, 0x100]));
        }
        let mut environment = vec![list(2005, &fonts)];
        environment.push(master_style(4, &[look(0, &[], 0x2_0000, &[18, 0])]));
        environment.extend(self.environment.iter().cloned());
        let mut items = vec![
            record(1, 0, 1001, &head),
            list(1010, &environment),
            list(1035, &[list(0xf000, &[atom(0xf006, &drawings), store])]),
            Self::list(1, &self.masters, 200),
            Self::list(0, &self.slides, 300),
            Self::list(2, &self.notes, 600),
        ];
        if self.macros.is_some() {
            let macros = record(2, 0, 1024, &longs(&[950, 1, 2]));
            items.push(list(2000, &[list(1023, &[macros])]));
        } else {
            items.push(list(2000, &[]));
        }
        items.extend(self.extra.iter().cloned());
        items.push(atom(1002, &[]));
        list(1000, &items)
    }

    pub fn write(&self) -> Vec<u8> {
        let (store, pictures) = self.store();
        let mut objects = vec![(1, self.document(store))];
        for (first, pages) in [
            (200, &self.masters),
            (300, &self.slides),
            (600, &self.notes),
        ] {
            for (i, page) in pages.iter().enumerate() {
                objects.push((first + i as u32, page.record.clone()));
            }
        }
        for (i, object) in self.objects.iter().enumerate() {
            objects.push((100 + i as u32, object.clone()));
        }
        if let Some(master) = &self.notes_master {
            objects.push((900, master.clone()));
        }
        objects.extend(self.macros.iter().map(|m| (950, m.clone())));
        let mut stream = Vec::new();
        let mut directory = Vec::new();
        for (id, object) in objects {
            directory.extend(longs(&[1 << 20 | id, stream.len() as u32]));
            stream.extend(object);
        }
        let at = stream.len() as u32;
        stream.extend(atom(6002, &directory));
        let edit = stream.len() as u32;
        let mut last = longs(&[0, 0x0300_0000, 0, at, 1, 1_000]);
        last.extend([1, 0, 0, 0]);
        stream.extend(atom(4085, &last));

        let token = if self.is_encrypted {
            0xf3d1_c4df
        } else {
            0xe391_c05f
        };
        let mut user = longs(&[20, token, edit]);
        user.extend([4, 0, 0xf4, 3, 3, 0, 0, 0]);
        user.extend(*b"User");
        user.extend(longs(&[8]));
        let user = atom(4086, &user);

        let mut file = cfb::CompoundFile::create_with_version(
            // The version that programs of that time write.
            cfb::Version::V3,
            Cursor::new(Vec::new()),
        )
        .unwrap();
        let mut add = |name: &str, data: &[u8]| {
            file.create_stream(name).unwrap().write_all(data).unwrap();
        };
        add("/Current User", &user);
        add("/PowerPoint Document", &stream);
        if !pictures.is_empty() {
            add("/Pictures", &pictures);
        }
        for (name, data) in &self.streams {
            add(name, data);
        }
        file.into_inner().into_inner()
    }
}

/// Text settings of one level: marks for paragraphs and letters, each with their values.
pub fn look(para: u32, para_values: &[i16], char: u32, char_values: &[u8]) -> Vec<u8> {
    let mut out = para.to_le_bytes().to_vec();
    out.extend(shorts(para_values));
    out.extend(char.to_le_bytes());
    out.extend(char_values);
    out
}

/// A style for text of a kind, with one entry for each level.
pub fn master_style(kind: u16, levels: &[Vec<u8>]) -> Vec<u8> {
    let mut data = (levels.len() as u16).to_le_bytes().to_vec();
    for (i, level) in levels.iter().enumerate() {
        if kind >= 5 {
            data.extend((i as u16).to_le_bytes());
        }
        data.extend(level);
    }
    atom_of(4003, kind, &data)
}
