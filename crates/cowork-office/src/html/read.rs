//! Reads HTML into the model.

use std::collections::HashMap;
use std::sync::Arc;

use super::css::{Css, Sheet, Size, size};
use super::token::{Tag, Token, Tokens};
use super::{
    Align, Block, Cell, Inline, Kind, ListMark, Look, Paragraph, Picture, Rich, Span, Table,
    VerticalAlign,
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 200;
const MAX_TABLE_DEPTH: usize = 6;
/// Paragraphs, tables, and table cells together.
const MAX_ITEMS: usize = 40_000;
const MAX_PICTURES: usize = 300;
const MAX_PICTURE_BYTES: usize = 24 * 1024 * 1024;
const MAX_LINK: usize = 2_000;
const MAX_LEVEL: usize = 8;
const MAX_WORD_LISTS: usize = 1_000;

/// The content of an HTML document or fragment.
pub fn read(html: &str) -> Rich {
    let mut end = html.len().min(MAX_BYTES);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let mut reader = Reader {
        containers: vec![Container::default()],
        is_cut: end < html.len(),
        ..Reader::default()
    };
    for token in Tokens::new(&html[..end]) {
        if reader.items > MAX_ITEMS {
            reader.is_cut = true;
            break;
        }
        match token {
            Token::Style(css) => reader.sheet.read(css),
            Token::Text(text) => reader.text(&text),
            Token::Open(tag) => reader.open(&tag),
            Token::Close(name) => reader.close(&name),
        }
    }
    reader.pop_to(0);
    reader.end_paragraph();
    Rich {
        blocks: std::mem::take(&mut reader.containers[0].blocks),
        skipped_pictures: reader.skipped,
        is_cut: reader.is_cut,
    }
}

/// What an element passes on to what is in it.
#[derive(Debug, Clone, Default)]
struct State {
    look: Look,
    link: Option<Arc<str>>,
    kind: Kind,
    align: Option<Align>,
    vertical: Option<VerticalAlign>,
    fill: Option<[u8; 3]>,
    pre: bool,
    hidden: bool,
    right_to_left: bool,
    /// The bullet or number that Word writes as text.
    is_marker: bool,
    /// Every space is an ordinary one.
    plain_spaces: bool,
}

#[derive(Debug, Clone, Copy)]
struct List {
    id: usize,
    level: usize,
    ordered: bool,
    start: Option<i64>,
}

#[derive(Debug)]
struct Element {
    name: String,
    state: State,
    list: Option<List>,
    /// For an item that has not begun yet.
    mark: Option<ListMark>,
    /// For an item: what further paragraphs in it are.
    rest: Option<ListMark>,
}

/// A paragraph being read.
#[derive(Debug, Default)]
struct Open {
    paragraph: Paragraph,
    /// A list item whose kind is only known by its bullet or number.
    marker: Option<String>,
    /// Ends in a space that the next one adds nothing to.
    has_space: bool,
    /// Stays when there is nothing in it.
    is_blank_line: bool,
}

/// The document, or a table cell.
#[derive(Debug, Default)]
struct Container {
    blocks: Vec<Block>,
    open: Option<Open>,
    cell: Cell,
}

#[derive(Debug, Default)]
struct TableReader {
    table: Table,
    row: Option<Vec<Cell>>,
    /// Whether every cell so far in the row is a heading.
    is_heading_row: bool,
    in_head: bool,
    /// Whether the headings at the top have ended.
    has_body: bool,
    /// Widths of the cells of the first row.
    cell_widths: Vec<Option<f32>>,
}

#[derive(Default)]
struct Reader {
    sheet: Sheet,
    stack: Vec<Element>,
    containers: Vec<Container>,
    tables: Vec<TableReader>,
    lists: usize,
    /// Word's lists by name, and the levels that have had an item.
    word_lists: HashMap<String, (usize, u16)>,
    page_break: bool,
    items: usize,
    pictures: usize,
    picture_bytes: usize,
    skipped: usize,
    /// Tables inside one another that are too deep to be read as tables.
    deep_tables: usize,
    is_cut: bool,
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "pre"
            | "blockquote"
            | "table"
            | "caption"
            | "article"
            | "section"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "figure"
            | "figcaption"
            | "address"
            | "center"
            | "details"
            | "summary"
            | "fieldset"
            | "body"
    )
}

fn is_table_part(name: &str) -> bool {
    matches!(
        name,
        "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th"
    )
}

fn half_points(size: f32) -> Option<f32> {
    let size = (size * 2.0).round() / 2.0;
    (1.0..=1638.0).contains(&size).then_some(size)
}

fn link(address: &str) -> Option<Arc<str>> {
    let address = address.trim();
    let lower = address.get(..8).unwrap_or(address).to_ascii_lowercase();
    let is_known = ["http://", "https://", "mailto:", "tel:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme));
    let is_place = address.len() > 1 && address.starts_with('#');
    let is_clean = address.len() <= MAX_LINK && !address.contains(|c: char| c.is_control());
    ((is_known || is_place) && is_clean).then(|| address.into())
}

/// The bytes of a `data:` address that holds a picture.
fn embedded_picture(source: &str) -> Option<Vec<u8>> {
    let source = source.trim();
    if !source.get(..5)?.eq_ignore_ascii_case("data:") {
        return None;
    }
    let (kind, data) = source[5..].split_once(',')?;
    if !kind.to_ascii_lowercase().ends_with(";base64") {
        return None;
    }
    let data: String = data
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '=')
        .collect();
    let bytes = data_encoding::BASE64_NOPAD.decode(data.as_bytes()).ok()?;
    let is_known = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF8");
    is_known.then_some(bytes)
}

impl State {
    /// What a tag does by itself.
    fn enter(&mut self, tag: &Tag) {
        let look = &mut self.look;
        match tag.name.as_str() {
            "b" | "strong" | "th" => look.bold = true,
            "i" | "em" | "cite" | "dfn" | "var" => look.italic = true,
            "u" | "ins" => look.underline = true,
            "s" | "strike" | "del" => look.strike = true,
            "sup" => (look.superscript, look.subscript) = (true, false),
            "sub" => (look.superscript, look.subscript) = (false, true),
            "code" | "tt" | "kbd" | "samp" => look.code = self.kind != Kind::Code,
            "mark" => look.highlight = Some([255, 255, 0]),
            "pre" => (self.pre, self.kind) = (true, Kind::Code),
            "blockquote" => self.kind = Kind::Quote,
            "center" => self.align = Some(Align::Center),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.kind = Kind::Heading(tag.name.as_bytes()[1] - b'0');
            }
            "a" => {
                if let Some(address) = tag.attr("href").and_then(link) {
                    self.link = Some(address);
                }
            }
            "font" => {
                let mut css = Css::default();
                if let Some(face) = tag.attr("face") {
                    css = Css::parse(&format!("font-family:{}", face.replace(';', "")));
                }
                css.color = tag
                    .attr("color")
                    .and_then(|c| super::css::color(&c.to_ascii_lowercase()));
                let sizes = [7.5, 10.0, 12.0, 13.5, 18.0, 24.0, 36.0];
                css.size = tag
                    .number("size")
                    .and_then(|n| sizes.get(usize::try_from(n).ok()?.checked_sub(1)?))
                    .map(|size| Size::Points(*size));
                self.apply(&css, 1.0);
            }
            _ => {}
        }
    }

    /// What style rules do. `scale` turns the points of the rules into real ones.
    fn apply(&mut self, css: &Css, scale: f32) {
        let look = &mut self.look;
        look.bold = css.bold.unwrap_or(look.bold);
        look.italic = css.italic.unwrap_or(look.italic);
        // A line under an outer element stays under what is in it.
        look.underline |= css.underline.unwrap_or(false);
        look.strike |= css.strike.unwrap_or(false);
        if let Some(raised) = css.raised {
            look.superscript = raised > 0;
            look.subscript = raised < 0;
        }
        if let Some(color) = css.color {
            look.color = color.filter(|c| *c != [0; 3]);
        }
        if let Some(font) = &css.font {
            look.font = Some(font.as_str().into());
        }
        match css.size {
            Some(Size::Points(points)) => {
                look.size = half_points(points * scale).or(look.size);
            }
            // Raised text is small by itself.
            Some(Size::Times(times)) if !look.superscript && !look.subscript => {
                look.size = look.size.and_then(|s| half_points(s * times));
            }
            _ => {}
        }
        self.align = css.align.or(self.align);
        self.vertical = css.vertical.or(self.vertical);
        self.pre = css.pre.unwrap_or(self.pre);
        self.hidden |= css.hidden.unwrap_or(false);
        self.right_to_left = css.right_to_left.unwrap_or(self.right_to_left);
    }
}

impl Reader {
    fn state(&self) -> State {
        self.stack
            .last()
            .map_or_else(State::default, |e| e.state.clone())
    }

    fn container(&mut self) -> &mut Container {
        let last = self.containers.len() - 1;
        &mut self.containers[last]
    }

    /// Points for a width or height, given by a style or an attribute.
    fn length(&self, css: Option<Size>, tag: &Tag, name: &str) -> Option<f32> {
        let from_css = match css {
            Some(Size::Points(points)) => Some(points),
            _ => None,
        };
        let from_attr = || match size(tag.attr(name)?)? {
            Size::Points(points) => Some(points),
            Size::Times(_) => None,
        };
        from_css
            .or_else(from_attr)
            .filter(|n| (0.5..=20_000.0).contains(n))
    }

    fn open(&mut self, tag: &Tag) {
        let name = tag.name.as_str();
        let inline = tag.attr("style");
        let mut css = self.sheet.of(name, tag.attr("class").unwrap_or_default());
        if let Some(style) = inline {
            css.add(&Css::parse(style));
        }
        match name {
            "br" => return self.line_break(tag, &css),
            "hr" => {
                self.close_open("p");
                self.end_paragraph();
                self.items += 1;
                return self.container().blocks.push(Block::Rule);
            }
            "img" => return self.picture(tag, &css),
            "col" => return self.column(tag, &css),
            "meta" | "link" | "input" | "wbr" | "base" | "area" | "embed" | "source" | "param"
            | "track" => return,
            _ => {}
        }
        if is_table_part(name) {
            let is_deep = name == "table"
                && (self.tables.len() >= MAX_TABLE_DEPTH || self.stack.len() + 8 > MAX_DEPTH);
            if self.deep_tables > 0 || is_deep || self.stack.len() >= MAX_DEPTH {
                self.deep_tables += usize::from(name == "table");
                self.is_cut = true;
                return self.end_paragraph();
            }
            if !self.open_table_part(name) {
                return;
            }
        }
        if is_block(name) {
            self.close_open("p");
            if name == "li" {
                self.close_open("li");
            }
            self.end_paragraph();
        }
        if self.stack.len() >= MAX_DEPTH {
            return;
        }
        let mut state = self.state();
        state.enter(tag);
        match name {
            "u" | "ins" if css.underline == Some(false) => state.look.underline = false,
            "s" | "strike" | "del" if css.strike == Some(false) => state.look.strike = false,
            _ => {}
        }
        let scale = if self.sheet.is_appkit { 4.0 / 3.0 } else { 1.0 };
        state.apply(&css, scale);
        self.enter_paint(tag, &css, &mut state);
        if let Some(side) = tag.attr("align").filter(|_| css.align.is_none()) {
            let side = Css::parse(&format!("text-align:{}", side.replace(';', "")));
            state.align = side.align.or(state.align);
        }
        match tag.attr("dir") {
            Some("rtl") => state.right_to_left = true,
            Some("ltr") => state.right_to_left = false,
            _ => {}
        }
        for class in tag.attr("class").unwrap_or_default().split(' ') {
            match class {
                "MsoTitle" => state.kind = Kind::Title,
                "MsoSubtitle" => state.kind = Kind::Subtitle,
                "MsoQuote" | "MsoIntenseQuote" => state.kind = Kind::Quote,
                "Apple-converted-space" => state.plain_spaces = true,
                _ => {}
            }
        }
        let mut element = Element {
            name: name.to_owned(),
            state,
            list: None,
            mark: None,
            rest: None,
        };
        match name {
            "ul" | "ol" => element.list = Some(self.list(tag)),
            // Text in a table doesn't follow the side that the table is on.
            "table" => element.state.align = None,
            "li" => self.item(tag, &css, &mut element),
            _ => {}
        }
        if let Some(list) = &css.mso_list {
            if list == "ignore" {
                element.state.is_marker = true;
            } else if is_block(name) && name != "li" {
                self.word_item(list, &mut element);
            }
        }
        if css.page_break == Some(true) && is_block(name) {
            self.page_break = true;
        }
        let is_tab = inline.is_some_and(|style| style.contains("mso-tab-count"));
        if is_tab && !element.state.hidden && !element.state.is_marker {
            self.push(&element.state, "\t");
            element.state.hidden = true;
        }
        self.stack.push(element);
        if matches!(name, "td" | "th") {
            self.open_cell(tag, &css);
        }
        if matches!(name, "table") {
            let has_border = tag.number("border").is_some_and(|n| n > 0);
            self.note_border(has_border || css.border == Some(true));
        }
    }

    /// The background, which is a highlight behind text and a fill in a table.
    fn enter_paint(&self, tag: &Tag, css: &Css, state: &mut State) {
        let color = css.background.or_else(|| {
            let color = tag.attr("bgcolor")?;
            super::css::color(&color.to_ascii_lowercase())
        });
        let Some(color) = color else {
            return;
        };
        let color = color.filter(|c| *c != [255; 3]);
        if is_table_part(&tag.name) {
            state.fill = color;
        } else if !is_block(&tag.name) && tag.name != "html" {
            state.look.highlight = color;
        }
    }

    fn list(&mut self, tag: &Tag) -> List {
        let ordered = tag.name == "ol";
        let around = self
            .stack
            .iter()
            .rev()
            .take_while(|e| !matches!(e.name.as_str(), "td" | "th"))
            .find_map(|e| e.list);
        let id = match around {
            // Numbers of an inner list start again by themselves.
            Some(around) if around.ordered == ordered => around.id,
            _ => {
                self.lists += 1;
                self.lists
            }
        };
        List {
            id,
            level: around.map_or(0, |a| (a.level + 1).min(MAX_LEVEL)),
            ordered,
            start: tag.number("start").filter(|_| ordered),
        }
    }

    fn item(&mut self, tag: &Tag, css: &Css, element: &mut Element) {
        if css.marker.as_deref() == Some("none") {
            return;
        }
        let found = self
            .stack
            .iter_mut()
            .rev()
            .take_while(|e| !matches!(e.name.as_str(), "td" | "th"))
            .find_map(|e| e.list.as_mut());
        let list = match found {
            Some(list) => list,
            // An item copied without its list.
            None => &mut List {
                id: 0,
                level: 0,
                ordered: false,
                start: None,
            },
        };
        let start = list.start.take();
        let mark = ListMark {
            list: list.id,
            level: list.level as u8,
            ordered: list.ordered,
            start: tag.number("value").filter(|_| list.ordered).or(start),
            continues: false,
        };
        element.mark = Some(mark);
        element.rest = Some(ListMark {
            start: None,
            continues: true,
            ..mark
        });
    }

    /// A paragraph that Word says is in a list, such as `l0 level1 lfo1`.
    fn word_item(&mut self, text: &str, element: &mut Element) {
        let mut words = text.split_ascii_whitespace();
        let (Some(list), Some(level)) = (words.next(), words.next()) else {
            return;
        };
        let Some(number) = level
            .strip_prefix("level")
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        let level_index = number.clamp(1, MAX_LEVEL + 1) - 1;
        let mut key = format!("{list} {}", words.next().unwrap_or_default());
        if self.word_lists.len() >= MAX_WORD_LISTS {
            key.clear();
        }
        if !self.word_lists.contains_key(&key) {
            self.lists += 1;
            self.word_lists.insert(key.clone(), (self.lists, 0));
        }
        let format = self.sheet.list_format(list, level);
        let is_bullet = format.is_some_and(|f| f == "bullet" || f == "image");
        let id = self.word_lists.get(&key).map_or(0, |l| l.0);
        element.mark = Some(ListMark {
            list: id,
            level: level_index as u8,
            ordered: !is_bullet && format.is_some(),
            start: None,
            continues: false,
        });
    }

    fn close(&mut self, name: &str) {
        // These have no end tag, but `</p>` and `</br>` are written by mistake.
        if name == "br" {
            return self.line_break(&Tag::default(), &Css::default());
        }
        if self.deep_tables > 0 && is_table_part(name) {
            self.deep_tables -= usize::from(name == "table");
            return self.end_paragraph();
        }
        self.close_open(name);
        if is_block(name) {
            self.end_paragraph();
        }
    }

    /// Ends the innermost element with this name, and all that is in it. Text can't end the table
    /// cell it is in, nor a cell the table.
    fn close_open(&mut self, name: &str) {
        let found = self.stack.iter().rposition(|e| {
            e.name == name
                || match e.name.as_str() {
                    "table" => name != "table",
                    "td" | "th" => !is_table_part(name),
                    "ul" | "ol" => name == "li",
                    _ => false,
                }
        });
        if let Some(at) = found.filter(|at| self.stack[*at].name == name) {
            self.pop_to(at);
        }
    }

    fn pop_to(&mut self, len: usize) {
        while self.stack.len() > len {
            let Some(name) = self.stack.last().map(|e| e.name.clone()) else {
                return;
            };
            if name == "li" && self.stack.last().is_some_and(|e| e.mark.is_some()) {
                // An item with nothing in it.
                self.paragraph();
                if let Some(open) = &mut self.container().open {
                    open.is_blank_line = true;
                }
            }
            if is_block(&name) || is_table_part(&name) {
                self.end_paragraph();
            }
            self.stack.pop();
            match name.as_str() {
                "td" | "th" => self.end_cell(),
                "tr" => self.end_row(),
                "table" => self.end_table(),
                "thead" => {
                    if let Some(table) = self.tables.last_mut() {
                        table.in_head = false;
                    }
                }
                _ => {}
            }
        }
    }

    /// Makes room for a part of a table. Returns `false` for one that has no table.
    fn open_table_part(&mut self, name: &str) -> bool {
        if name == "table" {
            self.close_open("p");
            self.end_paragraph();
            self.tables.push(TableReader::default());
            self.items += 1;
            return true;
        }
        if self.tables.is_empty() {
            // Excel can leave out the table around its rows.
            if !matches!(name, "tr" | "td" | "th") {
                return false;
            }
            self.open(&Tag {
                name: "table".into(),
                ..Tag::default()
            });
        }
        self.close_open("td");
        self.close_open("th");
        if name != "td" && name != "th" {
            self.close_open("tr");
        }
        match name {
            "thead" => {
                if let Some(table) = self.tables.last_mut() {
                    table.in_head = true;
                }
            }
            "tr" => self.begin_row(),
            "td" | "th" if self.tables.last().is_some_and(|t| t.row.is_none()) => {
                self.begin_row();
            }
            _ => {}
        }
        true
    }

    fn begin_row(&mut self) {
        self.end_row();
        if let Some(table) = self.tables.last_mut() {
            table.row = Some(Vec::new());
            table.is_heading_row = true;
        }
    }

    fn open_cell(&mut self, tag: &Tag, css: &Css) {
        let span = |name| tag.number(name).unwrap_or(1).clamp(1, 512) as usize;
        let state = self.state();
        let width = self.length(css.width, tag, "width");
        let cell = Cell {
            columns: span("colspan"),
            rows: span("rowspan"),
            fill: state.fill,
            align: state.align,
            vertical_align: state.vertical.or_else(|| {
                match tag.attr("valign")?.to_ascii_lowercase().as_str() {
                    "top" => Some(VerticalAlign::Top),
                    "middle" | "center" => Some(VerticalAlign::Middle),
                    "bottom" => Some(VerticalAlign::Bottom),
                    _ => None,
                }
            }),
            lines: css.lines.map(Option::flatten),
            blocks: Vec::new(),
        };
        if let Some(table) = self.tables.last_mut() {
            table.is_heading_row &= tag.name == "th" || table.in_head;
            if table.table.rows.is_empty() {
                table.cell_widths.push(width.filter(|_| cell.columns == 1));
                let more = cell.columns - 1;
                table
                    .cell_widths
                    .resize(table.cell_widths.len() + more, None);
            }
        }
        self.note_border(css.border == Some(true));
        self.items += 1;
        self.containers.push(Container {
            cell,
            ..Container::default()
        });
        // The fill of the cell is not a highlight, and its side is its own.
        if let Some(element) = self.stack.last_mut() {
            element.state.fill = None;
            element.state.align = None;
            element.state.look.highlight = None;
            element.state.kind = Kind::Body;
        }
    }

    fn note_border(&mut self, has_border: bool) {
        if let Some(table) = self.tables.last_mut() {
            table.table.has_borders |= has_border;
        }
    }

    fn column(&mut self, tag: &Tag, css: &Css) {
        let width = self.length(css.width, tag, "width");
        let count = tag.number("span").unwrap_or(1).clamp(1, 512) as usize;
        if let (Some(width), Some(table)) = (width, self.tables.last_mut())
            && table.table.widths.len() < 1_024
        {
            let widths = &mut table.table.widths;
            widths.resize(widths.len() + count, width);
        }
    }

    fn end_cell(&mut self) {
        if self.containers.len() < 2 {
            return;
        }
        self.end_paragraph();
        let Some(mut done) = self.containers.pop() else {
            return;
        };
        done.cell.blocks = done.blocks;
        if let Some(row) = self.tables.last_mut().and_then(|t| t.row.as_mut()) {
            row.push(done.cell);
        }
    }

    fn end_row(&mut self) {
        let Some(table) = self.tables.last_mut() else {
            return;
        };
        let Some(row) = table.row.take() else {
            return;
        };
        if table.is_heading_row && !row.is_empty() && !table.has_body {
            table.table.header_rows += 1;
        } else {
            table.has_body = true;
        }
        table.table.rows.push(row);
    }

    fn end_table(&mut self) {
        self.end_row();
        let Some(mut done) = self.tables.pop() else {
            return;
        };
        if done.table.widths.is_empty() {
            let known: Option<Vec<f32>> = done.cell_widths.into_iter().collect();
            done.table.widths = known.unwrap_or_default();
        }
        // Rows at the end with no cells are only there for their height.
        while done.table.rows.last().is_some_and(Vec::is_empty) {
            done.table.rows.pop();
        }
        if done.table.rows.iter().any(|row| !row.is_empty()) {
            self.container().blocks.push(Block::Table(done.table));
        }
    }

    /// The paragraph that content goes in, which begins here when there is none.
    fn paragraph(&mut self) -> &mut Open {
        if self.container().open.is_none() {
            let state = self.state();
            let mut mark = None;
            let mut is_word = false;
            for element in self.stack.iter_mut().rev() {
                if matches!(element.name.as_str(), "td" | "th") {
                    break;
                }
                if let Some(new) = element.mark.take() {
                    is_word = element.rest.is_none();
                    mark = Some(new);
                    break;
                }
                if element.rest.is_some() {
                    mark = element.rest;
                    break;
                }
            }
            self.items += 1;
            let page_break = std::mem::take(&mut self.page_break);
            self.container().open = Some(Open {
                paragraph: Paragraph {
                    kind: state.kind,
                    align: state.align,
                    right_to_left: state.right_to_left,
                    page_break,
                    list: mark,
                    inlines: Vec::new(),
                },
                marker: is_word.then(String::new),
                ..Open::default()
            });
        }
        self.container().open.get_or_insert_default()
    }

    fn end_paragraph(&mut self) {
        let Some(mut open) = self.container().open.take() else {
            return;
        };
        if let (Some(marker), Some(mark)) = (&open.marker, &mut open.paragraph.list) {
            self.settle_word_item(marker, mark);
        }
        let inlines = &mut open.paragraph.inlines;
        if let Some(Inline::Text(last)) = inlines.last_mut() {
            // The last line break of a block only ends its line.
            if last.text.ends_with('\n') || open.has_space {
                last.text.pop();
            }
            if last.text.is_empty() {
                inlines.pop();
            }
        }
        // A space that holds a line open.
        let is_filler = matches!(&inlines[..], [Inline::Text(only)] if only.text == "\u{a0}");
        if is_filler {
            inlines.clear();
            open.is_blank_line = true;
        }
        if !inlines.is_empty() || open.is_blank_line {
            let paragraph = Block::Paragraph(open.paragraph);
            self.container().blocks.push(paragraph);
        }
    }

    /// Finds out from its bullet or number what kind of list a Word paragraph is in.
    fn settle_word_item(&mut self, marker: &str, mark: &mut ListMark) {
        let text = marker.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}');
        let label = text.trim_matches(['(', ')', '.', '[', ']']);
        let has_number = label.starts_with(|c: char| c.is_ascii_digit());
        let is_label = has_number
            || (label.len() < text.len()
                && !label.is_empty()
                && label.chars().all(|c| c.is_ascii_alphabetic()));
        mark.ordered |= is_label;
        let Some((_, levels)) = self.word_lists.values_mut().find(|l| l.0 == mark.list) else {
            return;
        };
        let level = 1 << mark.level;
        if mark.ordered && *levels & level == 0 {
            // The last number of a label such as 2.1.3 is this level's.
            let number = label.rsplit('.').next().and_then(|n| n.parse().ok());
            mark.start = number.filter(|n| *n != 1);
        }
        *levels |= level;
    }

    fn line_break(&mut self, tag: &Tag, css: &Css) {
        if css.page_break == Some(true) {
            self.end_paragraph();
            self.page_break = true;
            return;
        }
        let state = self.state();
        if state.hidden || tag.attr("class") == Some("Apple-interchange-newline") {
            return;
        }
        let open = self.paragraph();
        open.is_blank_line = true;
        if open.has_space
            && let Some(Inline::Text(last)) = open.paragraph.inlines.last_mut()
        {
            last.text.pop();
        }
        self.push(&state, "\n");
    }

    fn text(&mut self, text: &str) {
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
        let is_blank = text.chars().all(is_space);
        // Most text is in an element that is already a paragraph, or is space between blocks.
        if is_blank && self.container().open.is_none() {
            let is_pre = self.stack.last().is_some_and(|e| e.state.pre);
            if !is_pre || text.contains(['\n', '\r']) {
                return;
            }
        }
        let state = self.state();
        if state.hidden {
            return;
        }
        if state.is_marker {
            if let Some(marker) = &mut self.paragraph().marker
                && marker.len() < 64
            {
                marker.push_str(text);
            }
            return;
        }
        if state.pre {
            // A line break right after the tag is not part of the text.
            let text = match &self.container().open {
                None => text.strip_prefix('\n').unwrap_or(text),
                Some(_) => text,
            };
            let clean: String = text
                .replace("\r\n", "\n")
                .chars()
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                .collect();
            if !clean.is_empty() {
                self.push(&state, &clean);
            }
            return;
        }
        let open = self.paragraph();
        let mut has_space = open.has_space;
        let mut previous = match open.paragraph.inlines.last() {
            Some(Inline::Text(span)) => span.text.chars().next_back(),
            Some(Inline::Picture(_)) => Some('x'),
            None => None,
        };
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if is_space(c) {
                if !has_space && !matches!(previous, None | Some('\n')) {
                    out.push(' ');
                    has_space = true;
                    previous = Some(' ');
                }
                continue;
            }
            if c.is_control() {
                continue;
            }
            // Editors write spaces in a row with ones that don't break.
            let c = if c == '\u{a0}'
                && (state.plain_spaces
                    || previous == Some(' ')
                    || chars.peek().is_some_and(|n| is_space(*n) || *n == '\u{a0}'))
            {
                ' '
            } else {
                c
            };
            out.push(c);
            has_space = false;
            previous = Some(c);
        }
        if !out.is_empty() {
            self.push(&state, &out);
            self.paragraph().has_space = has_space;
        }
    }

    /// Adds text as it is.
    fn push(&mut self, state: &State, text: &str) {
        let mut look = state.look.clone();
        if state.link.is_some() {
            look.underline = false;
            look.color = None;
        }
        let open = self.paragraph();
        open.has_space = false;
        if let Some(Inline::Text(last)) = open.paragraph.inlines.last_mut()
            && last.look == look
            && last.link == state.link
        {
            last.text.push_str(text);
            return;
        }
        open.paragraph.inlines.push(Inline::Text(Span {
            text: text.to_owned(),
            look,
            link: state.link.clone(),
        }));
    }

    fn picture(&mut self, tag: &Tag, css: &Css) {
        let state = self.state();
        if state.hidden || css.hidden == Some(true) {
            return;
        }
        let bytes = tag
            .attr("src")
            .filter(|_| self.pictures < MAX_PICTURES && self.picture_bytes < MAX_PICTURE_BYTES)
            .and_then(embedded_picture);
        let Some(bytes) = bytes else {
            self.skipped += 1;
            return;
        };
        self.pictures += 1;
        self.picture_bytes += bytes.len();
        let picture = Picture {
            bytes: bytes.into(),
            width: self.length(css.width, tag, "width"),
            height: self.length(css.height, tag, "height"),
            alt: tag
                .attr("alt")
                .unwrap_or_default()
                .chars()
                .take(1_000)
                .collect(),
            link: state.link,
        };
        let open = self.paragraph();
        open.has_space = false;
        open.paragraph.inlines.push(Inline::Picture(picture));
    }
}
