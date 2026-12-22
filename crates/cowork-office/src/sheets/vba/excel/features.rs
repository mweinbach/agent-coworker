//! What a sheet and a workbook have besides cells: notes, shapes, links, page breaks, protection,
//! properties, and styles. Each kind has a module of its own, and this one finds it.

use std::rc::Rc;

use super::super::eval::Args;
use super::super::fault::Res;
use super::super::machine::Machine;
use super::super::value::Value;
use super::page::other_page_get;
use super::shape_looks::Part;
use super::shapes::Drawn;
use super::{Range, Thing, no_member};
use crate::sheets::model::Area;

#[derive(Debug, Clone)]
pub enum Feature {
    /// The notes on a sheet.
    Notes(u32),
    /// The box that shows a note.
    NoteBox(Range),
    /// The conversations on a sheet, and the one of a cell.
    Talks(u32),
    Talk(Range),
    Replies(Range),
    Reply(Range, usize),
    /// The writer of a remark, by its place in the conversation.
    Writer(Range, usize),
    /// A shape, by its place in the list of those that the macro knows.
    Shape(usize),
    /// Several shapes that are changed together.
    Shapes(Rc<[Thing]>),
    /// Old lists that have one kind of shape each.
    Drawn(u32, Drawn),
    ShapePart(Box<Thing>, Part),
    ShapeLink(usize),
    Link(u32, Area),
    /// Whether they are between rows, and the row or column that starts the page.
    Breaks(u32, bool),
    Break(u32, bool, u32),
    Protection(u32),
    EditRanges(u32),
    EditRange(u32, String),
    Panes,
    /// The headers of only the first page, or of the pages with even numbers.
    OtherPage,
    /// Whether they are those that people add.
    Properties(bool),
    Property(bool, String),
    Styles,
    Style(String),
    /// A part of a style, such as its font.
    StylePart(String, String),
    Gradient(Range),
    Stops(Range),
    Stop(Range, usize),
    Theme,
    ThemeColor(usize),
}

pub fn type_name(feature: &Feature) -> &'static str {
    match feature {
        Feature::Notes(_) => "Comments",
        Feature::NoteBox(_) | Feature::Shape(_) => "Shape",
        Feature::Talks(_) | Feature::Replies(_) => "CommentsThreaded",
        Feature::Talk(_) | Feature::Reply(..) => "CommentThreaded",
        Feature::Writer(..) => "Author",
        Feature::Shapes(_) => "ShapeRange",
        Feature::Drawn(_, kind) => kind.type_name(),
        Feature::ShapePart(_, part) => part.type_name(),
        Feature::ShapeLink(_) | Feature::Link(..) => "Hyperlink",
        Feature::Breaks(_, true) => "HPageBreaks",
        Feature::Breaks(_, false) => "VPageBreaks",
        Feature::Break(_, true, _) => "HPageBreak",
        Feature::Break(_, false, _) => "VPageBreak",
        Feature::Protection(_) => "Protection",
        Feature::EditRanges(_) => "AllowEditRanges",
        Feature::EditRange(..) => "AllowEditRange",
        Feature::Panes => "Panes",
        Feature::OtherPage => "Page",
        Feature::Properties(_) => "DocumentProperties",
        Feature::Property(..) => "DocumentProperty",
        Feature::Styles => "Styles",
        Feature::Style(_) => "Style",
        Feature::StylePart(..) => "StyleFormat",
        Feature::Gradient(_) => "LinearGradient",
        Feature::Stops(_) => "ColorStops",
        Feature::Stop(..) => "ColorStop",
        Feature::Theme => "ThemeColorScheme",
        Feature::ThemeColor(_) => "ThemeColor",
    }
}

/// Whether something is of a class that has another name than its own type.
pub fn is_a(feature: &Feature, class: &str) -> bool {
    match feature {
        Feature::Shape(_) => matches!(
            class,
            "button" | "textbox" | "picture" | "rectangle" | "oval" | "line"
        ),
        Feature::ShapePart(_, part) => part.is_a(class),
        _ => false,
    }
}

pub fn is_same(a: &Feature, b: &Feature) -> bool {
    match (a, b) {
        (Feature::Shape(a), Feature::Shape(b)) => a == b,
        (Feature::Style(a), Feature::Style(b)) => a.eq_ignore_ascii_case(b),
        (Feature::Link(a, b), Feature::Link(c, d)) => (a, b) == (c, d),
        _ => false,
    }
}

impl Machine<'_> {
    pub(super) fn feature_get(&mut self, feature: &Feature, name: &str, args: &Args) -> Res {
        match feature {
            Feature::Notes(sheet) => self.notes_get(*sheet, name, args),
            Feature::NoteBox(range) => self.note_box_get(range, name, args),
            Feature::Talks(sheet) => self.talks_get(*sheet, name, args),
            Feature::Talk(range) => self.talk_get(range, 0, name, args),
            Feature::Replies(range) => self.replies_get(range, name, args),
            Feature::Reply(range, at) => self.talk_get(range, *at, name, args),
            Feature::Writer(range, at) => self.writer_get(range, *at, name),
            Feature::Shape(at) => self.shape_get(*at, name, args),
            Feature::Shapes(shapes) => self.shape_range_get(shapes, name, args),
            Feature::Drawn(sheet, kind) => self.drawn_get(*sheet, *kind, name, args),
            Feature::ShapePart(shape, part) => self.shape_part_get(shape, part, name, args),
            Feature::ShapeLink(at) => self.shape_link_get(*at, name),
            Feature::Link(sheet, area) => self.link_get(*sheet, *area, name, args),
            Feature::Breaks(sheet, is_row) => self.breaks_get(*sheet, *is_row, name, args),
            Feature::Break(sheet, is_row, at) => self.break_get(*sheet, *is_row, *at, name),
            Feature::Protection(sheet) => self.protection_get(*sheet, name),
            Feature::EditRanges(sheet) => self.edit_ranges_get(*sheet, name, args),
            Feature::EditRange(sheet, title) => self.edit_range_get(*sheet, title, name),
            Feature::Panes => self.panes_get(name, args),
            Feature::OtherPage => other_page_get(name),
            Feature::Properties(is_custom) => self.properties_get(*is_custom, name, args),
            Feature::Property(is_custom, own) => self.property_get(*is_custom, own, name),
            Feature::Styles => self.styles_get(name, args),
            Feature::Style(own) => self.style_get(own, name, args),
            Feature::StylePart(own, part) => self.style_part_get(own, part, name, args),
            Feature::Gradient(range) => self.gradient_get(range, name),
            Feature::Stops(range) => self.stops_get(range, name, args),
            Feature::Stop(range, at) => self.stop_get(range, *at, name),
            Feature::Theme => self.theme_get(name, args),
            Feature::ThemeColor(at) => self.theme_color_get(*at, name),
        }
    }

    pub(super) fn feature_put(&mut self, feature: &Feature, name: &str, value: Value) -> Res<()> {
        match feature {
            Feature::NoteBox(range) => self.note_box_put(range, name, &value),
            Feature::Shape(at) => self.shape_put(*at, name, value),
            Feature::Shapes(shapes) => {
                for shape in shapes.iter() {
                    self.excel_put(shape, name, &Args::default(), value.clone())?;
                }
                Ok(())
            }
            Feature::Drawn(sheet, kind) => {
                for shape in self.drawn_on(*sheet, *kind)? {
                    self.excel_put(&shape, name, &Args::default(), value.clone())?;
                }
                Ok(())
            }
            Feature::ShapePart(shape, part) => self.shape_part_put(shape, part, name, value),
            Feature::ShapeLink(at) => self.shape_link_put(*at, name, &value),
            Feature::Link(sheet, area) => self.link_put(*sheet, *area, name, &value),
            Feature::Break(sheet, is_row, at) => self.break_put(*sheet, *is_row, *at, name, &value),
            Feature::Panes => self.window_put(name, value),
            Feature::OtherPage => self.other_page_put(name, &value),
            Feature::EditRange(sheet, title) => self.edit_range_put(*sheet, title, name, &value),
            Feature::Property(is_custom, own) => self.property_put(*is_custom, own, name, value),
            Feature::Style(own) => self.style_put(own, name, value),
            Feature::StylePart(own, part) => self.style_part_put(own, part, name, value),
            Feature::Gradient(range) => self.gradient_put(range, name, &value),
            Feature::Stop(range, at) => self.stop_put(range, *at, name, value),
            _ => no_member(),
        }
    }
}
