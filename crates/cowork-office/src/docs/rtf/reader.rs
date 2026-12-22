//! Goes through the file with the formatting that is in force.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::zip_guard::MAX_OOXML_TEXT_CHARS;

use super::super::codepage;
use super::super::convert::{TOO_LONG, left_out};
use super::super::wml::{
    Change, Comment, Finished, Look, Media, Note, Paint, Para, Parts, Stamp, Story, date,
    is_plain_field, para_beyond, text_beyond, usual,
};
use super::header::{LevelChange, NewLevel, NewStyle, OldNumber, Tables, page_of};
use super::looks::{CharLook, ParaLook, apply_border};
use super::pages::{Pages, note_format};
use super::plain::{Units, said};
use super::rows::NewRow;
use super::shapes::{NewPicture, NewShape};
use super::tokens::{Token, Tokens};

/// Deeper than any real file. Groups in groups past this read as if they were not nested.
const MAX_GROUPS: usize = 10_000;
/// Text apart from the body, such as a note in a text box in a header.
const MAX_STORIES: usize = 8;
const MAX_FIELDS: usize = 30;
const MAX_TABLES: usize = 10;
const MAX_BANDS: usize = 2000;
/// XML of all parts together.
const MAX_XML: usize = 8 * MAX_OOXML_TEXT_CHARS;
/// Names, addresses, and other words that aren't text of the document.
const MAX_WORDS: usize = 20_000;
/// Text of a list mark that a paragraph brings along.
const MAX_MARKER: usize = 200;

/// Groups with something that isn't text of the document.
const HIDDEN: &[&str] = &[
    "rsidtbl",
    "themedata",
    "filetbl",
    "nonshppict",
    "nonesttables",
    "xe",
    "tc",
    "tcn",
    "rxe",
    "txe",
    "objdata",
    "objclass",
    "shprslt",
    "keycode",
    "template",
    "ftnsep",
    "ftnsepc",
    "ftncn",
    "aftnsep",
    "aftnsepc",
    "aftncn",
    "NeXTGraphic",
    // The same equation as a picture.
    "mmathPict",
];

/// Where text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dest {
    Text,
    Skip,
    /// Kept in `words` until its group ends.
    Words,
    Fonts,
    Colors,
    Styles,
    Authors,
    /// The definitions of lists, and a level of one.
    Lists,
    Level,
    Uses,
    OldNumber,
    Picture,
    Shape,
    ShapeValue,
    Form,
    /// Only some groups in it count.
    Groups,
}

/// What the words of a group are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Words {
    LevelText,
    Before,
    After,
    Marker,
    Code,
    BeginBookmark,
    EndBookmark,
    Initials,
    Author,
    CommentDate,
    CommentPlace,
    BeginComment,
    EndComment,
    PropertyName,
    PropertyValue,
    Title,
    Creator,
    Subject,
    Keywords,
}

/// What has to be done when a group ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opened {
    Font,
    Style,
    Level,
    Use,
    Words(Words),
    Picture,
    Shape,
    BoxText,
    Field,
    Band(bool, &'static str),
    Note,
    Comment,
    NestedRow,
    OldNumber,
}

#[derive(Debug, Clone, Default)]
struct TextState {
    look: CharLook,
    /// What it comes to in a paragraph of a style.
    made: RefCell<Option<(i32, Look)>>,
}

#[derive(Debug, Clone)]
struct State {
    dest: Dest,
    opened: Option<Opened>,
    /// Characters after a Unicode one that stand in for it.
    spare: i32,
    text: Rc<TextState>,
    para: Rc<ParaLook>,
    number: Option<Rc<OldNumber>>,
}

/// A field that is open.
#[derive(Debug, Default)]
struct Field {
    /// Whether the new document has the field, or only its result.
    is_kept: bool,
    has_result: bool,
    /// What to show when there is no result.
    value: Option<String>,
    /// What was chosen in a form field, and what it starts out with.
    form: [Option<i32>; 2],
}

/// Text that is read on its own.
struct Open {
    story: Story,
    /// For a note, whether it is a footnote.
    footnote: Option<bool>,
    /// Whether the note has its number in its own text.
    has_number: bool,
    /// The look of the number in front of the note.
    number: Option<Look>,
    comment: usize,
    fields: Vec<Field>,
    /// Text of a list mark that belongs in front of the next text.
    marker: String,
    /// Whether the mark of the paragraph began with a tab.
    has_tab: bool,
}

impl Open {
    fn new(next_id: u32) -> Self {
        Self {
            story: Story::new(next_id),
            footnote: None,
            has_number: false,
            number: None,
            comment: 0,
            fields: Vec::new(),
            marker: String::new(),
            has_tab: false,
        }
    }
}

struct Reader {
    state: State,
    stack: Vec<State>,
    /// Groups that were too deep to keep.
    deeper: usize,
    tables: Tables,
    /// The code page of the whole file.
    page: u16,
    /// Text whose code page is not looked up yet.
    bytes: Vec<u8>,
    words: String,
    units: Units,
    is_optional: bool,

    color: [Option<u8>; 3],
    /// The font that text has when nothing else is said.
    usual_font: i32,
    font: (i32, Option<u16>),
    style: NewStyle,
    level: NewLevel,
    /// The number of the use, its list, and what is different in it.
    list_use: (i32, i32, Vec<LevelChange>),
    old_number: OldNumber,
    /// The last numbering of that kind, and its list.
    last_number: Option<(Rc<OldNumber>, u32, u8)>,

    stories: Vec<Open>,
    next_id: u32,
    written: usize,
    is_full: bool,
    pages: Pages,
    /// The rows being read, for each depth of tables, and the one that the next words are about.
    rows: [NewRow; MAX_TABLES],
    row: usize,
    /// Whether an Apple program wrote the file.
    is_apple: bool,
    /// The paragraph border that the next words are about, or all four.
    border: Option<usize>,
    pictures: Vec<NewPicture>,
    shapes: Vec<NewShape>,
    property: String,
    skipped: usize,
    has_objects: bool,
    has_equations: bool,

    media: Media,
    bands: Vec<(bool, Finished)>,
    footnotes: Vec<Note>,
    endnotes: Vec<Note>,
    comments: Vec<Comment>,
    /// The comment for each number that marks where one begins and ends.
    comment_ids: HashMap<String, usize>,
    next_comment: Comment,
    bookmarks: HashMap<String, usize>,
    /// The look of the automatic number of a note, if that was the text just before.
    number: Option<Look>,
    parts: Parts,
}

/// The document and notes on what a reader would miss in it.
pub fn read(bytes: &[u8]) -> Result<(Parts, Vec<String>), String> {
    let mut reader = Reader::new();
    let mut pending = 0;
    for token in Tokens::new(bytes) {
        match token {
            Token::Byte(_) | Token::Char(_) if pending > 0 => {
                pending -= 1;
                continue;
            }
            Token::Word(word, _) if pending > 0 && said(word).is_some() => {
                pending -= 1;
                continue;
            }
            Token::Open | Token::Close => pending = 0,
            _ => {}
        }
        if let Token::Word("u", number) = token {
            reader.flush();
            if let Some(c) = reader.units.push(number.unwrap_or(0)) {
                reader.put(c.encode_utf8(&mut [0; 4]));
            }
            pending = reader.state.spare;
        } else {
            reader.take(token);
        }
        if reader.is_full {
            return Err(TOO_LONG.into());
        }
    }
    reader.finish()
}

/// The first word of a field's code, and what follows it.
fn field_name(code: &str) -> (&str, &str) {
    let code = code.trim_start();
    code.split_once(char::is_whitespace).unwrap_or((code, ""))
}

/// The font and character of a field for a symbol.
fn symbol(code: &str) -> Option<(String, u32)> {
    let (name, rest) = field_name(code);
    if !name.eq_ignore_ascii_case("SYMBOL") {
        return None;
    }
    let number = rest.split_whitespace().next()?;
    let number = match number.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => number.parse().ok()?,
    };
    let font = rest.split_once("\\f").map_or("", |f| f.1).trim_start();
    let font = match font.strip_prefix('"') {
        Some(font) => font.split('"').next(),
        None => font.split_whitespace().next(),
    };
    let font = font.filter(|f| !f.is_empty()).unwrap_or("Symbol");
    Some((font.to_owned(), number))
}

impl Reader {
    fn new() -> Self {
        let mut out = Self {
            state: State {
                dest: Dest::Text,
                opened: None,
                spare: 1,
                text: Rc::default(),
                para: Rc::default(),
                number: None,
            },
            stack: Vec::new(),
            deeper: 0,
            tables: Tables::default(),
            page: codepage::WESTERN,
            bytes: Vec::new(),
            words: String::new(),
            units: Units::default(),
            is_optional: false,
            color: [None; 3],
            usual_font: 0,
            font: (0, None),
            style: NewStyle::default(),
            level: NewLevel::default(),
            list_use: (0, 0, Vec::new()),
            old_number: OldNumber::default(),
            last_number: None,
            stories: vec![Open::new(1000)],
            next_id: 1000,
            written: 0,
            is_full: false,
            pages: Pages::default(),
            rows: Default::default(),
            row: 0,
            is_apple: false,
            border: None,
            pictures: Vec::new(),
            shapes: Vec::new(),
            property: String::new(),
            skipped: 0,
            has_objects: false,
            has_equations: false,
            media: Media::default(),
            bands: Vec::new(),
            footnotes: Vec::new(),
            endnotes: Vec::new(),
            comments: Vec::new(),
            comment_ids: HashMap::new(),
            next_comment: Comment::default(),
            bookmarks: HashMap::new(),
            number: None,
            parts: Parts::default(),
        };
        out.set_usual_font();
        out
    }

    /// The formatting that text starts out with and goes back to.
    fn set_usual_font(&mut self) {
        self.tables.chars = usual(self.tables.font_name(self.usual_font));
        self.plain();
    }

    fn plain(&mut self) {
        self.state.text = Rc::new(TextState {
            look: CharLook::new(self.tables.chars.clone(), self.usual_font),
            made: RefCell::default(),
        });
    }

    fn open(&mut self) -> &mut Open {
        // The body is there until the end.
        self.stories.last_mut().expect("the body")
    }

    fn check_size(&mut self) {
        let open: usize = self.stories.iter().map(|s| s.story.size()).sum();
        let body = self.stories[0].story.size();
        self.is_full |= body > MAX_OOXML_TEXT_CHARS || self.written + open > MAX_XML;
    }

    fn take(&mut self, token: Token<'_>) {
        match token {
            Token::Byte(byte) => {
                match (self.state.dest, self.pictures.last_mut()) {
                    (Dest::Picture, Some(picture)) => picture.push_digit(byte),
                    (Dest::Skip, _) => {}
                    _ => self.bytes.push(byte),
                }
                return;
            }
            Token::Char(c) => {
                self.flush();
                self.put(c.encode_utf8(&mut [0; 4]));
            }
            Token::Open => {
                self.flush();
                if self.stack.len() >= MAX_GROUPS {
                    self.deeper += 1;
                    return;
                }
                self.stack.push(self.state.clone());
                let in_style = self.state.opened == Some(Opened::Style);
                self.state.opened = None;
                if self.state.dest == Dest::Styles && !in_style {
                    self.begin_style();
                }
                if self.state.dest == Dest::Fonts {
                    self.state.opened = Some(Opened::Font);
                }
            }
            Token::Close => {
                self.flush();
                if self.deeper > 0 {
                    self.deeper -= 1;
                } else {
                    self.close();
                }
            }
            Token::Optional => {
                self.flush();
                self.is_optional = true;
                return;
            }
            Token::Binary(data) => {
                if let (Dest::Picture, Some(picture)) = (self.state.dest, self.pictures.last_mut())
                {
                    picture.push(data);
                }
            }
            Token::Word(word, value) => {
                self.flush();
                if self.state.dest != Dest::Skip {
                    self.word(word, value);
                } else if word == "ud" {
                    // The same text once more, in Unicode.
                    self.state.dest = Dest::Text;
                }
            }
        }
        self.is_optional = false;
    }

    // --- Text ------------------------------------------------------------------------------

    /// Takes in the text so far, which is in the code page of the font in force.
    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        let page = match self.state.dest {
            Dest::Fonts => self.font.1,
            _ => self.tables.font_page(self.state.text.look.font),
        };
        // Names are never in symbols.
        let in_text = self.state.dest == Dest::Text;
        let page = page.filter(|p| in_text || *p != codepage::SYMBOLS);
        let text = codepage::decode(&bytes, page.unwrap_or(self.page));
        self.put(&text);
        self.bytes = bytes;
        self.bytes.clear();
    }

    fn put(&mut self, text: &str) {
        match self.state.dest {
            Dest::Text => self.put_text(text),
            Dest::Words | Dest::ShapeValue | Dest::Fonts | Dest::Styles => {
                if self.words.len() + text.len() <= MAX_WORDS {
                    self.words.push_str(text);
                }
                // Not every file has a group for each font.
                if self.state.dest == Dest::Fonts && text.ends_with(';') {
                    self.end_font();
                }
            }
            Dest::Colors => {
                for _ in text.matches(';') {
                    let color = std::mem::take(&mut self.color);
                    let is_set = color.iter().any(Option::is_some);
                    self.tables.add_color(match is_set {
                        true => Paint::Rgb(color.map(Option::unwrap_or_default)),
                        false => Paint::Auto,
                    });
                }
            }
            Dest::Authors => {
                for part in text.split_inclusive(';') {
                    if self.words.len() < 1000 {
                        self.words.push_str(part.trim_end_matches(';'));
                    }
                    if part.ends_with(';') && self.tables.authors.len() < MAX_WORDS {
                        let name = std::mem::take(&mut self.words);
                        self.tables.authors.push(name.trim().to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    fn put_text(&mut self, text: &str) {
        if !text.contains(|c: char| c >= ' ' || c == '\t' || c == '\n') {
            return;
        }
        self.number = None;
        self.write_marker();
        let look = self.look();
        let font = self.state.text.look.chars.fonts.latin.clone();
        let story = &mut self.open().story;
        // Characters of symbol fonts are in the private area of Unicode.
        for part in text.split_inclusive(|c| ('\u{f020}'..='\u{f0ff}').contains(&c)) {
            let mut chars = part.chars();
            let last = chars.next_back();
            match (last, &font) {
                (Some(c @ '\u{f020}'..='\u{f0ff}'), Some(font)) => {
                    story.text(chars.as_str(), &look);
                    story.symbol(font, c as u16, &look);
                }
                _ => {
                    let is_shown = |c: &char| *c >= ' ' || matches!(c, '\t' | '\n');
                    let part: String = part.chars().filter(is_shown).collect();
                    story.text(&part, &look);
                }
            }
        }
        self.check_size();
    }

    /// Shows the list mark that came with the paragraph, if there is no list to make one.
    fn write_marker(&mut self) {
        let marker = std::mem::take(&mut self.open().marker);
        if marker.is_empty() {
            return;
        }
        if self.list(true).is_some() {
            // The number stands at the first tab stop and not at the start of the line.
            self.open().has_tab = self.is_apple && marker.starts_with('\t');
        } else {
            let look = self.look();
            self.open().story.text(&marker, &look);
        }
    }

    fn change(&self, look: &CharLook) -> Change {
        let stamp = |by: Option<(i32, i32)>| {
            let (author, time) = by?;
            let author = usize::try_from(author).ok();
            let author = author.and_then(|a| self.tables.authors.get(a));
            Some(Arc::new(Stamp {
                author: author.cloned().unwrap_or_default(),
                date: date(time.cast_unsigned()),
            }))
        };
        Change {
            inserted: stamp(look.inserted),
            deleted: stamp(look.deleted),
        }
    }

    /// The formatting of text here, as far as the styles don't say it.
    fn look(&self) -> Look {
        let (text, style) = (&self.state.text, self.state.para.style);
        if let Some((of, look)) = &*text.made.borrow()
            && *of == style
        {
            return look.clone();
        }
        let own = &text.look;
        let para = self
            .tables
            .para_style(style)
            .map_or(&self.tables.chars, |s| s.2);
        let run = own.style.and_then(|s| self.tables.char_style(s));
        let mut chars = text_beyond(&own.chars, para, run.map(|r| r.1));
        chars.style = run.map(|r| r.0.clone());
        let look = Look::new(&chars, self.change(own));
        *text.made.borrow_mut() = Some((style, look.clone()));
        look
    }

    // --- Paragraphs ------------------------------------------------------------------------

    fn depth(&self) -> usize {
        let para = &self.state.para;
        let depth = para.depth.unwrap_or(0).clamp(0, 100) as usize;
        depth.max(para.in_table.into())
    }

    /// The list and level of the paragraph. `ask` only asks whether there is one.
    fn list(&mut self, ask: bool) -> Option<(u32, u8)> {
        if let Some(list) = self.state.para.list {
            return Some((self.tables.list_use(list)?, self.state.para.level));
        }
        let number = self.state.number.clone()?;
        if let Some((last, list, level)) = &self.last_number
            && *last == number
        {
            return Some((*list, *level));
        }
        let (list, level) = number.list()?;
        if ask {
            return Some((0, level));
        }
        let list = self.tables.add_own_list(list)?;
        self.last_number = Some((number, list, level));
        Some((list, level))
    }

    fn end_para(&mut self, depth: usize, section: Option<&str>) {
        self.write_marker();
        let mut own = self.state.para.para.clone();
        own.list = self.list(false);
        let has_tab = std::mem::take(&mut self.open().has_tab);
        if has_tab && !own.tabs.is_empty() {
            let left = own.left.unwrap_or(0);
            own.first = Some(own.tabs.remove(0).position.saturating_sub(left));
        }
        if let Some(number) = &self.state.number
            && own.left.is_none()
            && let Some((left, first)) = number.indent()
        {
            (own.left, own.first) = (Some(left), Some(first));
        }
        if self.state.number.is_none() {
            self.last_number = None;
        }
        let style = self.tables.para_style(self.state.para.style);
        let nothing = Para::default();
        let mut para = para_beyond(&own, style.map_or(&nothing, |s| s.1));
        if own.list.is_some() {
            // The indents of a list win over those of the style, so its own have to be said.
            para.left = Some(own.left.unwrap_or(0));
            para.first = Some(own.first.unwrap_or(0));
        }
        para.style = style.map(|s| s.0.clone());
        if own.list.is_none() && self.tables.has_list(self.state.para.style) {
            // The list of the style doesn't count here.
            para.list = Some((0, 0));
        }
        let look = self.look();
        self.open().story.end_para(depth, &para, &look, section);
        self.check_size();
    }

    fn end_cell(&mut self, depth: usize) {
        self.end_para(depth, None);
        self.open().story.end_cell(depth);
    }

    /// Makes the next words about a row in this many tables.
    fn begin_row(&mut self, depth: usize) {
        self.row = depth.clamp(1, MAX_TABLES) - 1;
    }

    fn end_row(&mut self, depth: usize) {
        self.begin_row(depth);
        let mut row = self.rows[self.row].row(self.is_apple);
        if self.is_apple && depth > 1 {
            // The widths are as if the table had the whole page for itself.
            row.table.percent = Some(5000);
        }
        self.row = 0;
        self.open().story.end_row(depth, row);
        self.check_size();
    }

    fn end_section(&mut self) {
        if self.stories.len() > 1 {
            return self.end_para(0, None);
        }
        let page = self.pages.end_section();
        self.end_para(0, Some(&page));
    }

    // --- Groups ----------------------------------------------------------------------------

    fn close(&mut self) {
        let Some(outer) = self.stack.pop() else {
            return;
        };
        let had_fonts = self.state.dest == Dest::Fonts && outer.dest != Dest::Fonts;
        let opened = self.state.opened;
        if let Some(opened) = opened {
            self.end_group(opened, &outer);
        }
        self.state = outer;
        if had_fonts {
            self.set_usual_font();
        }
        // The numbering is said in a group of its own, but counts for what follows.
        if opened == Some(Opened::OldNumber) {
            self.state.number = Some(Rc::new(std::mem::take(&mut self.old_number)));
        }
    }

    /// Starts text of its own. False when there is too much of it inside each other.
    fn begin_story(&mut self, opened: Opened) -> bool {
        if self.stories.len() >= MAX_STORIES {
            self.state.dest = Dest::Skip;
            return false;
        }
        self.state.dest = Dest::Text;
        self.state.opened = Some(opened);
        self.state.para = Rc::default();
        self.state.number = None;
        self.plain();
        let next_id = self.stories.last().map_or(0, |s| s.story.next_id());
        self.stories.push(Open::new(next_id.max(self.next_id)));
        true
    }

    fn end_story(&mut self) -> (Open, Finished) {
        // Its last paragraph often has no end of its own.
        if self.open().story.has_text() {
            self.end_para(self.depth(), None);
        }
        let mut open = self.stories.pop().expect("a story that was begun");
        let story = std::mem::replace(&mut open.story, Story::new(0));
        let out = story.finish();
        self.next_id = self.next_id.max(out.next_id);
        self.written += out.xml.len();
        (open, out)
    }

    fn begin_words(&mut self, words: Words) {
        // There is one place for them, and words in words are nothing that people see.
        if matches!(self.state.dest, Dest::Words | Dest::ShapeValue) {
            self.state.dest = Dest::Skip;
            return;
        }
        self.words.clear();
        self.state.dest = Dest::Words;
        self.state.opened = Some(Opened::Words(words));
    }

    fn begin_style(&mut self) {
        self.words.clear();
        self.style = NewStyle::default();
        self.state.opened = Some(Opened::Style);
        self.state.para = Rc::default();
        self.plain();
    }

    fn end_font(&mut self) {
        let name = std::mem::take(&mut self.words);
        self.tables.add_font(self.font.0, &name, self.font.1);
    }

    fn end_group(&mut self, opened: Opened, outer: &State) {
        match opened {
            Opened::Font => self.end_font(),
            Opened::Style => {
                let name = std::mem::take(&mut self.words);
                let look = &self.state.para;
                let list = look.list.map(|l| (l, look.level));
                let chars = self.state.text.look.chars.clone();
                self.tables
                    .add_style(&self.style, &name, look.para.clone(), list, chars);
            }
            Opened::Level => {
                let level = std::mem::take(&mut self.level);
                let chars = self.state.text.look.chars.clone();
                let level = level.finish(self.state.para.para.clone(), chars);
                if outer.dest == Dest::Lists {
                    self.tables.add_level(level);
                } else if let Some(change) = self.list_use.2.last_mut() {
                    change.2 = Some(level);
                }
            }
            Opened::Use => {
                let (number, list, changes) = std::mem::take(&mut self.list_use);
                self.tables.add_use(number, list, changes);
            }
            Opened::Words(words) => self.end_words(words, outer),
            Opened::Picture => self.end_picture(outer),
            Opened::Shape => self.end_shape(outer),
            Opened::BoxText => {
                let text = self.end_story().1;
                if let Some(shape) = self.shapes.last_mut() {
                    shape.text = Some(text);
                }
            }
            Opened::Field => self.end_field(),
            Opened::Band(header, pages) => {
                let text = self.end_story().1;
                if self.bands.len() < MAX_BANDS {
                    self.pages.add_band(header, pages, self.bands.len());
                    self.bands.push((header, text));
                }
            }
            Opened::Note => self.end_note(outer),
            Opened::Comment => {
                let (open, text) = self.end_story();
                let next = std::mem::take(&mut self.next_comment);
                if let Some(comment) = self.comments.get_mut(open.comment) {
                    *comment = Comment { text, ..next };
                    self.open().story.comment_reference(open.comment);
                }
            }
            Opened::NestedRow => self.row = 0,
            // Taken over when the state of the outer group is back.
            Opened::OldNumber => {}
        }
    }

    fn end_note(&mut self, outer: &State) {
        let (open, text) = self.end_story();
        let footnote = open.footnote.unwrap_or(true);
        // A mark that someone typed is in front of the note, raised like a number would be.
        let is_raised = outer.text.look.chars.vertical == Some("superscript");
        let custom = open.number.is_none() && !open.has_number && is_raised;
        let list = match footnote {
            true => &mut self.footnotes,
            false => &mut self.endnotes,
        };
        list.push(Note { text });
        let id = list.len();
        self.state = outer.clone();
        let look = open.number.unwrap_or_else(|| self.look());
        self.open()
            .story
            .note_reference(footnote, id, custom, &look);
    }

    fn end_words(&mut self, kind: Words, outer: &State) {
        let words = std::mem::take(&mut self.words);
        let name = words.trim();
        let properties = &mut self.parts.properties;
        match kind {
            Words::LevelText => self.level.set_text(&words),
            Words::Before => self.old_number.before = words,
            Words::After => self.old_number.after = words,
            Words::Marker => {
                let shown = |c: &char| *c >= ' ' || *c == '\t';
                self.open().marker = words.chars().filter(shown).take(MAX_MARKER).collect();
            }
            Words::Code => {
                self.state = outer.clone();
                self.end_code(&words);
            }
            Words::BeginBookmark => {
                let id = self.bookmarks.len();
                if !self.bookmarks.contains_key(name) && id < MAX_WORDS {
                    self.bookmarks.insert(name.to_owned(), id);
                    self.open().story.begin_bookmark(id, name);
                }
            }
            Words::EndBookmark => {
                if let Some(id) = self.bookmarks.get(name).copied() {
                    self.open().story.end_bookmark(id);
                }
            }
            Words::Initials => self.next_comment.initials = name.to_owned(),
            Words::Author => self.next_comment.by.author = name.to_owned(),
            Words::CommentDate => {
                let time = name.parse::<i64>().ok();
                self.next_comment.by.date = time.and_then(|t| date(t as u32));
            }
            Words::CommentPlace => {
                // Another comment for the same place stays one of its own.
                let id = self.comment_ids.get(name).copied();
                if let Some(id) = id.filter(|id| self.comments[*id].text.xml.is_empty()) {
                    // The one that was made for a comment without a place is not needed.
                    let own = self.open().comment;
                    if own + 1 == self.comments.len() && own != id {
                        self.comments.pop();
                    }
                    self.open().comment = id;
                }
            }
            Words::BeginComment => {
                let id = self.comments.len();
                if !self.comment_ids.contains_key(name) && id < MAX_WORDS {
                    self.comment_ids.insert(name.to_owned(), id);
                    self.comments.push(Comment::default());
                    self.open().story.begin_comment(id);
                }
            }
            Words::EndComment => {
                if let Some(id) = self.comment_ids.get(name).copied() {
                    self.open().story.end_comment(id);
                }
            }
            Words::PropertyName => self.property = name.to_owned(),
            Words::PropertyValue => {
                let property = std::mem::take(&mut self.property);
                match (self.pictures.last_mut(), self.shapes.last_mut()) {
                    (Some(picture), _) => {
                        if property == "wzDescription" {
                            picture.alt = words;
                        }
                    }
                    (None, Some(shape)) => shape.set(&property, words),
                    _ => {}
                }
            }
            Words::Title => properties.title = name.to_owned(),
            Words::Creator => properties.author = name.to_owned(),
            Words::Subject => properties.subject = name.to_owned(),
            Words::Keywords => properties.keywords = name.to_owned(),
        }
    }

    // --- Fields, pictures, and shapes ------------------------------------------------------

    /// Knows what kind of field it is, now that its code is read.
    fn end_code(&mut self, code: &str) {
        let look = self.look();
        let name = field_name(code).0.to_owned();
        let open = self.open();
        let Some(field) = open.fields.last_mut().filter(|f| !f.has_result) else {
            return;
        };
        if let Some((font, number)) = symbol(code) {
            match u16::try_from(number) {
                Ok(code @ 0x20..=0xff) => open.story.symbol(&font, 0xf000 + code, &look),
                Ok(code) => open.story.symbol(&font, code, &look),
                Err(_) => {}
            }
            field.value = Some(String::new());
            return;
        }
        if name.eq_ignore_ascii_case("FORMCHECKBOX") {
            // 25 stands for a value that was never chosen.
            let [chosen, usual] = field.form;
            let is_on = chosen.filter(|c| *c != 25).or(usual) == Some(1);
            field.value = Some(if is_on { "\u{2612}" } else { "\u{2610}" }.into());
        }
        if !name.is_empty() && !is_plain_field(&name) {
            field.is_kept = true;
            open.story.begin_field(&look);
            open.story.text(code, &look);
        }
    }

    fn begin_result(&mut self) {
        let look = self.look();
        let open = self.open();
        let Some(field) = open.fields.last_mut() else {
            return;
        };
        field.has_result = true;
        if field.is_kept {
            open.story.separate_field(&look);
        } else if field.value.is_some() {
            self.state.dest = Dest::Skip;
        }
    }

    fn end_field(&mut self) {
        let look = self.look();
        let open = self.open();
        match open.fields.pop() {
            Some(Field { is_kept: true, .. }) => open.story.end_field(&look),
            Some(Field {
                value: Some(value), ..
            }) => open.story.text(&value, &look),
            _ => {}
        }
    }

    /// A field that has a word of its own.
    fn short_field(&mut self, code: &str, result: &str) {
        let look = self.look();
        let story = &mut self.open().story;
        story.begin_field(&look);
        story.text(code, &look);
        story.separate_field(&look);
        story.text(result, &look);
        story.end_field(&look);
    }

    fn end_picture(&mut self, outer: &State) {
        let Some(picture) = self.pictures.pop() else {
            return;
        };
        let Some(drawing) = picture.finish(&mut self.media) else {
            self.skipped += 1;
            return;
        };
        if outer.dest == Dest::ShapeValue {
            if let Some(shape) = self.shapes.last_mut() {
                shape.picture = Some(drawing);
            }
        } else if outer.dest == Dest::Text {
            self.write_marker();
            let look = self.look();
            self.open().story.drawing(&drawing, &look);
            self.check_size();
        }
    }

    fn end_shape(&mut self, outer: &State) {
        let Some(mut shape) = self.shapes.pop() else {
            return;
        };
        if let Some(group) = self.shapes.last() {
            shape.place_in(group);
        }
        if !matches!(outer.dest, Dest::Text | Dest::Shape) {
            return;
        }
        let text = shape.text.take();
        let story = &mut self.open().story;
        let text = text.map(|t| story.take_in(t));
        if let Some(drawing) = shape.finish(text) {
            let look = self.look();
            self.open().story.drawing(&drawing, &look);
        }
        self.check_size();
    }

    // --- Control words ---------------------------------------------------------------------

    fn word(&mut self, word: &str, value: Option<i32>) {
        if HIDDEN.contains(&word) {
            self.state.dest = Dest::Skip;
            return;
        }
        if self.begins_group(word) {
            return;
        }
        // In the list of styles, this only marks the kinds that came later.
        if self.is_optional && self.state.dest != Dest::Styles {
            // Whoever wrote this did not expect every reader to know it.
            self.state.dest = Dest::Skip;
            return;
        }
        let number = value.unwrap_or(0);
        match self.state.dest {
            Dest::Fonts => match word {
                "f" => self.font = (number, None),
                "fcharset" => self.font.1 = page_of(number),
                "cpg" => self.font.1 = u16::try_from(number).ok(),
                _ => {}
            },
            Dest::Colors => {
                let part = number.clamp(0, 255) as u8;
                match word {
                    "red" => self.color[0] = Some(part),
                    "green" => self.color[1] = Some(part),
                    "blue" => self.color[2] = Some(part),
                    _ => {}
                }
            }
            Dest::Styles => self.style_word(word, value),
            Dest::Lists | Dest::Level => {
                if word == "listid" {
                    self.tables.name_list(number);
                } else if !self.level.apply(word, number) {
                    self.format_word(word, value);
                }
            }
            Dest::Uses => self.use_word(word, number),
            Dest::OldNumber => {
                let tables = &self.tables;
                self.old_number.apply(word, value, tables);
            }
            Dest::Picture => {
                if let Some(picture) = self.pictures.last_mut() {
                    picture.apply(word, value);
                }
            }
            Dest::Shape => {
                if let Some(shape) = self.shapes.last_mut() {
                    shape.apply(word, value);
                }
            }
            Dest::Form => {
                let place = ["ffres", "ffdefres"].iter().position(|w| *w == word);
                if let (Some(place), Some(field)) = (place, self.open().fields.last_mut()) {
                    field.form[place] = value;
                }
            }
            Dest::Words => {
                if let Some(text) = said(word) {
                    self.put(text);
                } else {
                    // The font says which code page the words are in.
                    self.format_word(word, value);
                }
            }
            Dest::Text => self.text_word(word, value),
            _ => {}
        }
    }

    fn style_word(&mut self, word: &str, value: Option<i32>) {
        let number = value.unwrap_or(0);
        match word {
            "s" => self.style.number = number,
            "cs" => {
                self.style.number = number;
                self.style.is_character = true;
                // A character style only says what it adds.
                self.state.text = Rc::default();
            }
            "ts" | "tsrowd" | "ds" => self.style.is_other = true,
            "sbasedon" => self.style.base = value.filter(|v| *v != 222),
            "snext" => self.style.next = value,
            _ => drop(self.format_word(word, value)),
        }
    }

    fn use_word(&mut self, word: &str, number: i32) {
        let (own, list, changes) = &mut self.list_use;
        match word {
            "listid" => *list = number,
            "ls" => *own = number,
            "lfolevel" if changes.len() < 9 => changes.push((changes.len() as u8, None, None)),
            "levelstartat" => {
                if let Some(change) = changes.last_mut() {
                    change.1 = Some(number);
                }
            }
            _ => {}
        }
    }

    /// Words about how text and paragraphs look. False when it isn't one.
    fn format_word(&mut self, word: &str, value: Option<i32>) -> bool {
        match word {
            "plain" => {
                self.plain();
                return true;
            }
            "pard" => {
                self.state.para = Rc::default();
                self.state.number = None;
                self.border = None;
                return true;
            }
            _ => {}
        }
        if self.border_word(word, value) {
            return true;
        }
        // Apple's programs end a text background by going back to this color, which is white.
        let value = value.filter(|v| !(self.is_apple && word == "cb" && *v == 1));
        let tables = &self.tables;
        let para = Rc::make_mut(&mut self.state.para);
        if para.apply(word, value, &|n| tables.color(n)) {
            return true;
        }
        let text = Rc::make_mut(&mut self.state.text);
        let is_known = tables.known(|known| text.look.apply(word, value, known));
        if is_known {
            text.made.take();
        }
        is_known
    }

    fn border_word(&mut self, word: &str, value: Option<i32>) -> bool {
        const SIDES: [&str; 6] = ["brdrt", "brdrl", "brdrb", "brdrr", "brdrbtw", "box"];
        if let Some(side) = SIDES.iter().position(|s| *s == word) {
            self.border = Some(side);
            self.pages.leave_border();
            self.rows.iter_mut().for_each(NewRow::leave_border);
            return true;
        }
        let Some(side) = self.border else {
            return false;
        };
        let number = value.unwrap_or(0);
        let color = self.tables.color(number);
        let borders = &mut Rc::make_mut(&mut self.state.para).para.borders;
        let (top, left) = (&mut borders.top, &mut borders.left);
        let (bottom, right) = (&mut borders.bottom, &mut borders.right);
        match side {
            0 => apply_border(&mut [top], word, number, color),
            1 => apply_border(&mut [left], word, number, color),
            2 => apply_border(&mut [bottom], word, number, color),
            3 => apply_border(&mut [right], word, number, color),
            4 => apply_border(&mut [&mut borders.inside_h], word, number, color),
            _ => apply_border(&mut [top, left, bottom, right], word, number, color),
        }
    }

    /// Words that say what a group holds. False when it isn't one.
    fn begins_group(&mut self, word: &str) -> bool {
        let state = &mut self.state;
        match word {
            "fonttbl" => {
                state.dest = Dest::Fonts;
                state.opened = Some(Opened::Font);
                self.words.clear();
            }
            "colortbl" => state.dest = Dest::Colors,
            "stylesheet" => state.dest = Dest::Styles,
            "revtbl" => {
                state.dest = Dest::Authors;
                self.words.clear();
            }
            "listtable" => state.dest = Dest::Lists,
            "list" if state.dest == Dest::Lists => self.tables.add_list(),
            "listname" | "listpicture" => state.dest = Dest::Skip,
            "listlevel" => {
                state.dest = Dest::Level;
                state.opened = Some(Opened::Level);
                state.para = Rc::default();
                state.text = Rc::default();
                self.level = NewLevel::default();
            }
            "leveltext" => self.begin_words(Words::LevelText),
            "levelnumbers" => state.dest = Dest::Skip,
            "listoverridetable" => state.dest = Dest::Uses,
            "listoverride" => {
                state.opened = Some(Opened::Use);
                self.list_use = (0, 0, Vec::new());
            }
            "listtext" | "pntext" => self.begin_words(Words::Marker),
            "pn" => {
                state.dest = Dest::OldNumber;
                state.opened = Some(Opened::OldNumber);
                self.old_number = OldNumber::default();
            }
            "pntxtb" if state.dest == Dest::OldNumber => self.begin_words(Words::Before),
            "pntxta" if state.dest == Dest::OldNumber => self.begin_words(Words::After),
            "info" | "picprop" => state.dest = Dest::Groups,
            "title" | "author" | "subject" | "keywords" if state.dest == Dest::Groups => {
                self.begin_words(match word {
                    "title" => Words::Title,
                    "author" => Words::Creator,
                    "subject" => Words::Subject,
                    _ => Words::Keywords,
                });
            }
            // Of a field in the code of another, the result counts.
            "field" | "fldrslt" if state.dest == Dest::Words => {}
            "field" => {
                let open = self.open();
                if open.fields.len() < MAX_FIELDS {
                    open.fields.push(Field::default());
                    self.state.opened = Some(Opened::Field);
                }
            }
            "fldinst" => self.begin_words(Words::Code),
            "fldrslt" => self.begin_result(),
            "formfield" => state.dest = Dest::Form,
            "bkmkstart" => self.begin_words(Words::BeginBookmark),
            "bkmkend" => self.begin_words(Words::EndBookmark),
            "pict" => {
                state.dest = Dest::Picture;
                state.opened = Some(Opened::Picture);
                self.pictures.push(NewPicture::new());
            }
            "shppict" => {}
            "shp" | "do" => {
                state.dest = Dest::Shape;
                state.opened = Some(Opened::Shape);
                self.shapes.push(NewShape::default());
            }
            "shpgrp" => {
                state.dest = Dest::Shape;
                state.opened = Some(Opened::Shape);
                self.shapes.push(NewShape::group());
            }
            "shpinst" | "sp" => {}
            "sn" => self.begin_words(Words::PropertyName),
            "sv" => {
                self.begin_words(Words::PropertyValue);
                if self.state.dest == Dest::Words {
                    self.state.dest = Dest::ShapeValue;
                }
            }
            "shptxt" | "dptxbxtext" => drop(self.begin_story(Opened::BoxText)),
            "object" => self.has_objects = true,
            "result" => {}
            "header" | "headerr" | "headerl" | "headerf" | "footer" | "footerr" | "footerl"
            | "footerf" => {
                let pages = match word.as_bytes()[6..] {
                    [b'l'] => "even",
                    [b'f'] => "first",
                    _ => "default",
                };
                self.begin_story(Opened::Band(word.starts_with("header"), pages));
            }
            "footnote" => {
                let number = self.number.take();
                if self.begin_story(Opened::Note) {
                    let open = self.open();
                    open.footnote = Some(true);
                    open.number = number;
                }
            }
            "atnid" => self.begin_words(Words::Initials),
            "atnauthor" => self.begin_words(Words::Author),
            "atndate" => self.begin_words(Words::CommentDate),
            "atnref" => self.begin_words(Words::CommentPlace),
            "atrfstart" => self.begin_words(Words::BeginComment),
            "atrfend" => self.begin_words(Words::EndComment),
            "annotation" => {
                if self.begin_story(Opened::Comment) {
                    self.open().comment = self.comments.len();
                    self.comments.push(Comment::default());
                }
            }
            "nesttableprops" => {
                state.opened = Some(Opened::NestedRow);
                self.begin_row(self.depth().max(2));
            }
            "moMath" => self.has_equations = true,
            "moMathPara" => {}
            // How the parts of an equation are put together.
            _ if word.starts_with('m') && word.ends_with("Pr") => state.dest = Dest::Skip,
            "upr" => state.dest = Dest::Skip,
            _ => return false,
        }
        true
    }

    fn text_word(&mut self, word: &str, value: Option<i32>) {
        let number = value.unwrap_or(0);
        if let Some(text) = said(word) {
            return self.put_text(text);
        }
        match word {
            "par" => self.end_para(self.depth(), None),
            "sect" => self.end_section(),
            "page" => self.write_break("\u{c}"),
            "column" => self.write_break("\u{b}"),
            "cell" => self.end_cell(1),
            "row" => self.end_row(1),
            "nestcell" => self.end_cell(self.depth().max(2)),
            "nestrow" => self.end_row(self.depth().max(2)),
            "uc" => self.state.spare = number.clamp(0, 16),
            "ansicpg" => self.page = u16::try_from(number).unwrap_or(self.page),
            "mac" => self.page = 10000,
            "pc" => self.page = 437,
            "pca" => self.page = 850,
            "cocoartf" => self.is_apple = true,
            "deff" => self.usual_font = number,
            "chftn" => self.note_number(),
            "ftnalt" => self.open().footnote = Some(false),
            "chpgn" => self.short_field(" PAGE ", "1"),
            "sectnum" => self.short_field(" SECTION ", "1"),
            "chdate" => self.short_field(" DATE ", ""),
            "chtime" => self.short_field(" TIME ", ""),
            "facingp" => self.parts.even_and_odd = true,
            "margmirror" => self.parts.mirror_margins = true,
            "deftab" => self.parts.tab_width = Some(number),
            "revisions" => self.parts.track_changes = true,
            _ => {
                if word == "trowd" && self.is_apple {
                    self.begin_row(self.depth());
                }
                let tables = &self.tables;
                let color = |n| tables.color(n);
                let row = &mut self.rows[self.row];
                if word.starts_with("pgbrdr") || word.contains("lbrdr") || word.contains("trbrdr") {
                    self.border = None;
                }
                if word.starts_with("pgbrdr") {
                    row.leave_border();
                }
                let used = row.apply(word, value, &color) || self.pages.apply(word, value, &color);
                if used || self.format_word(word, value) {
                    return;
                }
                let formats = &mut self.parts.note_formats;
                if let Some(format) = word.strip_prefix("ftn").and_then(note_format) {
                    formats[0] = Some(format);
                } else if let Some(format) = word.strip_prefix("aftn").and_then(note_format) {
                    formats[1] = Some(format);
                }
            }
        }
    }

    fn write_break(&mut self, mark: &str) {
        let look = self.look();
        self.open().story.text(mark, &look);
    }

    /// The automatic number of a note: in its own text, or in front of it.
    fn note_number(&mut self) {
        let look = self.look();
        let open = self.open();
        match open.footnote {
            Some(footnote) => {
                open.has_number = true;
                open.story.note_mark(footnote, &look);
            }
            None => self.number = Some(look),
        }
    }

    fn finish(mut self) -> Result<(Parts, Vec<String>), String> {
        self.flush();
        // A file that was cut off keeps what is there.
        while !self.stack.is_empty() {
            self.close();
        }
        let page = self.pages.end_section();
        let body = self.end_story().1;
        self.stories.push(Open::new(0));
        if self.is_full {
            return Err(TOO_LONG.into());
        }
        let mut notes = left_out(self.skipped, self.has_objects);
        if self.has_equations {
            notes.push("Equations show as plain text.".into());
        }
        let styles = self.tables.styles();
        let parts = Parts {
            body,
            section: page,
            styles,
            chars: std::mem::take(&mut self.tables.chars),
            lists: std::mem::take(&mut self.tables.lists),
            list_uses: std::mem::take(&mut self.tables.uses),
            bands: self.bands,
            footnotes: self.footnotes,
            endnotes: self.endnotes,
            comments: self.comments,
            media: self.media,
            ..self.parts
        };
        Ok((parts, notes))
    }
}
