//! Reads what holds other controls: a form, a frame, a multipage, or a page.
//!
//! Each has a storage of its own. The "f" stream describes the area and lists the controls on it,
//! and the "o" stream has those controls one after the other. Controls that hold others again have
//! a storage inside, named by their number. A multipage is an area with a tab strip and its pages,
//! and an "x" stream with the order of the pages.

use std::io::Read as _;
use std::path::Path;

use encoding_rs::Encoding;

use super::block::{
    Block, Bytes, CONTROL, DAMAGED, FORM, Result, SITE, form_font, picture, points, set, set_color,
    size,
};
use super::leaf;
use super::model::{
    Choice, CommandButton, Control, ControlKind, DEFAULT_SURFACE_SIZE, List, Look, MultiPage, Page,
    PictureAlign, PictureFit, PictureSizeMode, Range, ScrollBars, SpecialEffect, Surface, TabStrip,
    TextBox,
};
use crate::sheets::vba::project::Compound;

/// In all forms of a project together.
const MAX_CONTROLS: usize = 2_000;
const MAX_BYTES: u64 = 32 << 20;
const MAX_DEPTH: usize = 16;
const TOO_LARGE: &str = "The forms in this file are too large to be read.";
const TOO_MANY: &str = "The forms in this file have too many controls to be read.";
const TOO_DEEP: &str = "The form has too many frames inside each other to be read.";

/// The settings of an area that are bits of one number.
pub(super) const AREA_ENABLED: u32 = 1 << 2;
const HAS_NO_CLASSES: u32 = 1 << 15;
pub(super) const TAB_STOP: u32 = 1;
pub(super) const VISIBLE: u32 = 1 << 1;
pub(super) const DEFAULT_BUTTON: u32 = 1 << 2;
pub(super) const CANCEL_BUTTON: u32 = 1 << 3;
/// The control is in the "o" stream, and not in a storage of its own.
pub(super) const IN_STREAM: u32 = 1 << 4;
pub(super) const USUAL_SITE: u32 = 0x33;
/// Numbers from here on are places in the table of classes.
pub(super) const FIRST_CLASS: u16 = 0x8000;

/// An area with its controls, each with its number.
pub(super) struct Area {
    pub caption: String,
    pub width: f32,
    pub height: f32,
    pub is_enabled: bool,
    pub look: Look,
    pub surface: Surface,
    pub controls: Vec<(i32, Control)>,
}

/// What the list of an area says about one control.
struct Site {
    id: i32,
    is_in_stream: bool,
    stream_size: usize,
    is_any_text: bool,
    control: Control,
}

/// Reads the forms of one project, up to the limits for all of them together.
pub(super) struct Reader<'r, 'a> {
    file: &'r mut Compound<'a>,
    encoding: &'static Encoding,
    controls_left: usize,
    bytes_left: u64,
}

impl<'r, 'a> Reader<'r, 'a> {
    pub fn new(file: &'r mut Compound<'a>, encoding: &'static Encoding) -> Self {
        Self {
            file,
            encoding,
            controls_left: MAX_CONTROLS,
            bytes_left: MAX_BYTES,
        }
    }

    /// The text of a stream, or none when it is not there.
    pub fn text(&mut self, path: &Path) -> Result<Option<String>> {
        if !self.file.is_stream(path) {
            return Ok(None);
        }
        let bytes = self.stream(path)?;
        let text = self.encoding.decode_without_bom_handling(&bytes).0;
        Ok(Some(text.into_owned()))
    }

    fn stream(&mut self, path: &Path) -> Result<Vec<u8>> {
        let stream = self.file.open_stream(path).map_err(|_| DAMAGED)?;
        let length = stream.len();
        self.bytes_left = self.bytes_left.checked_sub(length).ok_or(TOO_LARGE)?;
        let mut bytes = Vec::new();
        let read = stream.take(length).read_to_end(&mut bytes);
        read.map_err(|_| DAMAGED)?;
        Ok(bytes)
    }

    pub fn area(&mut self, storage: &Path, depth: usize) -> Result<Area> {
        if depth > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        let bytes = self.stream(&storage.join("f"))?;
        let from = &mut Bytes(&bytes);
        let (mut area, settings) = read_area(from, self.encoding)?;
        let sites = self.sites(from, settings)?;
        let objects = self.stream(&storage.join("o"))?;
        let mut objects = Bytes(&objects);
        for site in sites {
            let own = if site.is_in_stream {
                objects.take(site.stream_size)?
            } else {
                &[]
            };
            let id = site.id;
            let control = self.control(site, own, storage, depth)?;
            area.controls.push((id, control));
        }
        Ok(area)
    }

    fn control(&mut self, site: Site, own: &[u8], parent: &Path, depth: usize) -> Result<Control> {
        let mut control = site.control;
        let storage = parent.join(format!("i{:02}", site.id));
        if control.kind.surface().is_some() {
            let area = self.area(&storage, depth + 1)?;
            fill_from_area(&mut control, area, |name| self.stream(&storage.join(name)))?;
            return Ok(control);
        }
        if matches!(control.kind, ControlKind::Unknown(_)) && !control.kind.is_text() {
            // Only its maker knows what is in there. It is left without a size.
            return Ok(control);
        }
        if site.is_in_stream {
            leaf::read(&mut control, own, site.is_any_text)?;
        } else {
            let own = self.stream(&storage.join("contents"))?;
            leaf::read(&mut control, &own, site.is_any_text)?;
        }
        Ok(control)
    }

    /// The list of the controls of an area.
    fn sites(&mut self, from: &mut Bytes, settings: u32) -> Result<Vec<Site>> {
        let mut classes = Vec::new();
        if settings & HAS_NO_CLASSES == 0 {
            for _ in 0..from.short()? {
                classes.push(class_id(from)?);
            }
        }
        let count = from.long()? as usize;
        self.controls_left = self.controls_left.checked_sub(count).ok_or(TOO_MANY)?;
        let size = from.long()? as usize;
        let all = from.take(size)?;
        let from = &mut Bytes(all);
        // How deep each control is and what it is. Both are the same for all of them.
        let mut described = 0;
        while described < count {
            from.byte()?;
            let number = from.byte()?;
            described += if number & 0x80 == 0 {
                1
            } else {
                from.byte()?;
                usize::from(number & 0x7F)
            };
        }
        let used = all.len() - from.0.len();
        from.take(used.next_multiple_of(4) - used)?;
        (0..count).map(|_| site(from, &classes)).collect()
    }
}

/// The class id of one entry of the table of classes.
fn class_id(from: &mut Bytes) -> Result<String> {
    let mut block = Block::open(from, SITE, 4)?;
    if block.has(4) {
        block.take(4, 2)?;
    }
    block.long(5)?;
    block.long(6)?;
    for bit in 7..=12 {
        block.short(bit)?;
    }
    block.long(13)?;
    block.short(14)?;
    if !block.has(0) {
        return Ok(String::new());
    }
    let id = uuid::Uuid::from_slice_le(block.take(16, 4)?).map_err(|_| DAMAGED)?;
    Ok(format!("{{{:X}}}", id.hyphenated()))
}

fn site(from: &mut Bytes, classes: &[String]) -> Result<Site> {
    let mut block = Block::open(from, SITE, 4)?;
    let name = block.long(0)?;
    let tag = block.long(1)?;
    let id = block.long(2)?.unwrap_or(0) as i32;
    block.long(3)?;
    let flags = block.long(4)?.unwrap_or(USUAL_SITE);
    let stream_size = block.long(5)?.unwrap_or(0) as usize;
    let tab_index = block.short(6)?;
    let class = block.short(7)?.unwrap_or(FIRST_CLASS - 1);
    block.short(9)?;
    let tip = block.long(11)?;
    let license = block.long(12)?;
    let source = block.long(13)?;
    let rows = block.long(14)?;

    let kind = kind_of(class).unwrap_or_else(|| {
        let place = class.checked_sub(FIRST_CLASS).map(usize::from);
        let class = place.and_then(|place| classes.get(place));
        ControlKind::Unknown(class.cloned().unwrap_or_default())
    });
    let mut control = Control::new(&block.text(name)?, kind);
    control.tag = block.text(tag)?;
    if let Some((left, top)) = block.pair(8)? {
        (control.left, control.top) = (points(left), points(top));
    }
    control.control_tip = block.text(tip)?;
    block.text(license)?;
    control.control_source = block.text(source)?;
    control.row_source = block.text(rows)?;
    control.tab_index = tab_index.map_or(-1, |n| (n as i16).max(-1));
    control.is_tab_stop = flags & TAB_STOP != 0;
    control.is_visible = flags & VISIBLE != 0;
    if let ControlKind::CommandButton(button) = &mut control.kind {
        button.is_default = flags & DEFAULT_BUTTON != 0;
        button.is_cancel = flags & CANCEL_BUTTON != 0;
    }
    Ok(Site {
        id,
        is_in_stream: flags & IN_STREAM != 0,
        stream_size,
        is_any_text: class == 15,
        control,
    })
}

/// The kinds that the file has numbers for. 15 is any of the text controls.
fn kind_of(number: u16) -> Option<ControlKind> {
    Some(match number {
        7 => ControlKind::Page(Page::default()),
        12 => ControlKind::Image(PictureFit::default()),
        14 => ControlKind::Frame(Surface::default()),
        15 | 23 => ControlKind::TextBox(TextBox::default()),
        16 => ControlKind::SpinButton(Range::spin_button()),
        17 => ControlKind::CommandButton(CommandButton::default()),
        18 => ControlKind::TabStrip(TabStrip::default()),
        21 => ControlKind::Label,
        24 => ControlKind::ListBox(List::default()),
        25 => ControlKind::ComboBox(List::default()),
        26 => ControlKind::CheckBox(Choice::default()),
        27 => ControlKind::OptionButton(Choice::default()),
        28 => ControlKind::ToggleButton(Choice::default()),
        47 => ControlKind::ScrollBar(Range::scroll_bar()),
        57 => ControlKind::MultiPage(MultiPage::default()),
        _ => return None,
    })
}

/// The area itself, and the bits of its settings. The list of the controls follows.
fn read_area(from: &mut Bytes, encoding: &'static Encoding) -> Result<(Area, u32)> {
    let mut block = Block::open(from, FORM, 4)?;
    let mut look = Control::new("", ControlKind::Frame(Surface::default())).look;
    let mut surface = Surface::default();
    set_color(&mut look.back_color, block.long(1)?);
    set_color(&mut look.fore_color, block.long(2)?);
    block.long(3)?;
    let settings = block.long(6)?.unwrap_or(AREA_ENABLED);
    look.has_border = block.byte(7)?.is_some_and(|border| border != 0);
    look.mouse_pointer = block.byte(8)?.unwrap_or(0);
    if let Some(bars) = block.byte(9)? {
        set(
            &mut surface.scroll_bars,
            Some(bars & 3),
            ScrollBars::from_number,
        );
        set(
            &mut surface.keep_scroll_bars,
            Some(bars >> 2 & 3),
            ScrollBars::from_number,
        );
        surface.is_scroll_bar_left = bars & 16 != 0;
    }
    block.long(13)?;
    block.short(15)?;
    surface.is_tab_kept_inside = block.byte(16)? == Some(2);
    let effect = block.byte(17)?;
    set(&mut look.special_effect, effect, SpecialEffect::from_number);
    set_color(&mut look.border_color, block.long(18)?);
    let caption = block.long(19)?;
    block.short(20)?;
    block.short(21)?;
    if let Some(zoom) = block.long(22)? {
        surface.zoom = zoom.clamp(10, 400) as u16;
    }
    let fit = &mut surface.picture_fit;
    let align = block.byte(23)?;
    set(&mut fit.align, align, PictureAlign::from_number);
    fit.is_tiled = block.has(24);
    let size_mode = block.byte(25)?;
    set(&mut fit.size_mode, size_mode, PictureSizeMode::from_number);
    block.long(26)?;
    block.long(27)?;
    let (width, height) = block.pair(10)?.map_or(DEFAULT_SURFACE_SIZE, size);
    if let Some(found) = block.pair(11)? {
        (surface.scroll_width, surface.scroll_height) = size(found);
    }
    if let Some(found) = block.pair(12)? {
        (surface.scroll_left, surface.scroll_top) = size(found);
    }
    let caption = block.text(caption)?;
    if block.has(15) {
        picture(from)?;
    }
    if block.has(20) {
        look.font = form_font(from, encoding)?;
    }
    if block.has(21) {
        look.picture = picture(from)?;
    }
    let area = Area {
        caption,
        width,
        height,
        is_enabled: settings & AREA_ENABLED != 0,
        look,
        surface,
        controls: Vec::new(),
    };
    Ok((area, settings))
}

/// Turns the area of a frame, a page, or a multipage into the control. `stream` reads a stream of
/// the same storage.
fn fill_from_area(
    control: &mut Control,
    area: Area,
    stream: impl FnOnce(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    control.width = area.width;
    control.height = area.height;
    control.is_enabled = area.is_enabled;
    control.caption = area.caption;
    control.look = area.look;
    match &mut control.kind {
        ControlKind::Frame(surface) => *surface = area.surface,
        ControlKind::Page(page) => page.surface = area.surface,
        ControlKind::MultiPage(pages) => {
            pages.surface = area.surface;
            return fill_pages(control, area.controls, &stream("x")?);
        }
        _ => {}
    }
    control.children = area.controls.into_iter().map(|(_, c)| c).collect();
    Ok(())
}

/// Puts the pages of a multipage in order, and gives them what the tab strip has for each.
fn fill_pages(
    control: &mut Control,
    mut controls: Vec<(i32, Control)>,
    order: &[u8],
) -> Result<()> {
    let is_strip = |c: &(i32, Control)| matches!(c.1.kind, ControlKind::TabStrip(_));
    let strip = controls.iter().position(is_strip).ok_or(DAMAGED)?;
    let (_, strip) = controls.remove(strip);
    let ControlKind::TabStrip(tabs) = strip.kind else {
        return Err(DAMAGED);
    };
    if let ControlKind::MultiPage(pages) = &mut control.kind {
        pages.tabs = tabs.look;
    }
    // The strip draws the tabs, so its text and colors are those that VBA gives to the control.
    control.look.font = strip.look.font;
    control.look.back_color = strip.look.back_color;
    control.look.fore_color = strip.look.fore_color;

    let from = &mut Bytes(order);
    // The first entry is for no page.
    let mut transitions = Vec::new();
    for _ in 0..=controls.len() {
        let mut block = Block::open(from, CONTROL, 4)?;
        let effect = block.long(1)?.filter(|effect| *effect <= 12);
        transitions.push((effect.unwrap_or(0), block.long(2)?.unwrap_or(0)));
    }
    let mut block = Block::open(from, CONTROL, 4)?;
    let count = block.long(1)?.unwrap_or(0) as usize;
    if count != controls.len() {
        return Err(DAMAGED);
    }
    // The bit alone says that the control is off.
    control.is_enabled &= !block.has(3);
    let mut tabs = tabs.tabs.into_iter();
    for (effect, period) in transitions.into_iter().skip(1) {
        let id = from.long()? as i32;
        let place = controls.iter().position(|c| c.0 == id).ok_or(DAMAGED)?;
        let (_, mut child) = controls.remove(place);
        let ControlKind::Page(page) = &mut child.kind else {
            return Err(DAMAGED);
        };
        page.transition_effect = effect;
        page.transition_period = period.min(10_000);
        if let Some(tab) = tabs.next() {
            child.caption = tab.caption;
            child.control_tip = tab.control_tip;
            child.tag = tab.tag;
            child.accelerator = tab.accelerator;
            child.is_visible = tab.is_visible;
            child.is_enabled = tab.is_enabled;
        }
        control.children.push(child);
    }
    Ok(())
}
