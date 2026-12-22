//! Objects that belong to forms: lists of controls, pages, and tabs, fonts and pictures, and the
//! values that events give back.

use std::cell::Cell;
use std::rc::Rc;

use super::super::convert::{to_bool, to_long, to_text};
use super::super::designer::{
    Choice, CommandButton, Control, ControlKind, Font, List, MatchEntry, MultiPage, OleColor, Page,
    PictureFit, Range, ShowDropButton, Surface, Tab, TabStrip, TextAlign, TextBox,
};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::objects::{Content, Object};
use super::super::value::Value;
use super::members::font_put;
use super::{FormState, MAX_CONTROLS};

/// What of a form an object stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Control(u32),
    /// The controls on the form, a frame, or a page, with those inside of others.
    Controls(Option<u32>),
    Pages(u32),
    Tabs(u32),
    Tab(u32, String),
    Font(Option<u32>),
    Picture(Option<u32>),
}

/// The argument of an event that code can change to say no, or to change a key.
#[derive(Debug)]
pub struct Returned {
    value: Cell<i32>,
    is_truth: bool,
}

impl Returned {
    pub fn new(value: i32, is_truth: bool) -> Self {
        Self {
            value: Cell::new(value),
            is_truth,
        }
    }

    pub fn number(&self) -> i32 {
        self.value.get()
    }

    pub fn get(&self) -> Value {
        if self.is_truth {
            Value::Bool(self.value.get() != 0)
        } else {
            Value::Integer(self.value.get() as i16)
        }
    }

    pub fn put(&self, value: &Value) -> Res<()> {
        self.value.set(if self.is_truth {
            to_bool(value)?.into()
        } else {
            to_long(value)?
        });
        Ok(())
    }

    pub fn type_name(&self) -> &'static str {
        if self.is_truth {
            "ReturnBoolean"
        } else {
            "ReturnInteger"
        }
    }
}

/// The controls that Controls.Add can make, with their sizes.
fn new_control(class: &str, name: &str) -> Option<Control> {
    let class = class.to_lowercase();
    let class = class.strip_prefix("forms.")?.split('.').next()?;
    let choice = Choice::default;
    let list = |match_entry| List {
        show_drop_button: ShowDropButton::Always,
        match_entry,
        ..List::default()
    };
    let (kind, width, height) = match class {
        "label" => (ControlKind::Label, 72.0, 18.0),
        "textbox" => (ControlKind::TextBox(TextBox::default()), 72.0, 18.0),
        "combobox" => (
            ControlKind::ComboBox(list(MatchEntry::Complete)),
            72.0,
            18.0,
        ),
        "listbox" => (
            ControlKind::ListBox(list(MatchEntry::FirstLetter)),
            72.0,
            72.0,
        ),
        "checkbox" => (ControlKind::CheckBox(choice()), 108.0, 18.0),
        "optionbutton" => (ControlKind::OptionButton(choice()), 108.0, 18.0),
        "togglebutton" => (ControlKind::ToggleButton(choice()), 72.0, 24.0),
        "commandbutton" => (
            ControlKind::CommandButton(CommandButton::default()),
            72.0,
            24.0,
        ),
        "frame" => (ControlKind::Frame(Surface::default()), 216.0, 144.0),
        "multipage" => (ControlKind::MultiPage(MultiPage::default()), 216.0, 144.0),
        "tabstrip" => (ControlKind::TabStrip(TabStrip::default()), 216.0, 144.0),
        "scrollbar" => (ControlKind::ScrollBar(Range::scroll_bar()), 12.75, 63.75),
        "spinbutton" => (ControlKind::SpinButton(Range::spin_button()), 12.75, 25.5),
        "image" => (ControlKind::Image(PictureFit::default()), 72.0, 72.0),
        _ => return None,
    };
    let mut control = Control::new(name, kind);
    (control.width, control.height) = (width, height);
    control.look.font = Font {
        name: "Tahoma".into(),
        size: 8.25,
        ..Font::default()
    };
    if matches!(
        control.kind,
        ControlKind::CommandButton(_) | ControlKind::ToggleButton(_)
    ) {
        control.text_align = TextAlign::Center;
        control.look.back_color = OleColor::BUTTON_FACE;
    }
    // Check boxes and options are off at first, and not in between.
    if matches!(
        control.kind,
        ControlKind::CheckBox(_) | ControlKind::OptionButton(_) | ControlKind::ToggleButton(_)
    ) {
        control.value = "0".into();
    }
    Some(control)
}

impl FormState {
    /// The controls inside of something, without pages, which are no controls for macros.
    fn listed(&self, inside: Option<u32>) -> Vec<u32> {
        let count = self.parts.borrow().len() as u32;
        let is_listed = |at: &u32| {
            let parts = self.parts.borrow();
            let part = &parts[*at as usize];
            !part.is_removed
                && !matches!(part.control.kind, ControlKind::Page(_))
                && inside
                    .is_none_or(|inside| *at != inside && self.chain(Some(*at)).contains(&inside))
        };
        (0..count).filter(is_listed).collect()
    }

    pub(super) fn tab_count(&self, at: u32) -> usize {
        match &self.parts.borrow()[at as usize].control.kind {
            ControlKind::TabStrip(strip) => strip.tabs.len(),
            _ => self.children(Some(at)).len(),
        }
    }

    /// A name that nothing on the form has, such as TextBox3.
    fn free_name(&self, start: &str) -> String {
        let names = self.names.borrow();
        let free = (1..=MAX_CONTROLS + 1).map(|n| format!("{start}{n}"));
        let mut free = free.filter(|name| !names.contains_key(&name.to_lowercase()));
        free.next().unwrap_or_default()
    }

    /// Takes a control and all that is on it off the form.
    fn remove(&self, at: u32) {
        let inside = self.listed(Some(at));
        let mut parts = self.parts.borrow_mut();
        let mut names = self.names.borrow_mut();
        for gone in inside.into_iter().chain([at]) {
            let part = &mut parts[gone as usize];
            part.is_removed = true;
            names.remove(&part.control.name.to_lowercase());
            if self.focus.get() == Some(gone) {
                self.focus.set(None);
            }
        }
    }
}

fn object(state: &Rc<FormState>, piece: Piece) -> Value {
    Value::Object(Object::new(Content::Form(state.clone(), piece)))
}

impl Machine<'_> {
    pub fn piece_get(
        &mut self,
        state: &Rc<FormState>,
        piece: &Piece,
        name: &str,
        args: &Args,
    ) -> Res {
        match piece {
            Piece::Control(at) => {
                if state.parts.borrow()[*at as usize].is_removed {
                    return Err(Fault::new(424));
                }
                self.control_get(state, *at, name, args)
            }
            Piece::Controls(inside) => self.controls_get(state, *inside, name, args),
            Piece::Pages(at) | Piece::Tabs(at) => self.tabs_get(state, piece, *at, name, args),
            Piece::Tab(at, tab) => tab_get(state, *at, tab, name),
            Piece::Font(at) => state.look(*at, |look| {
                let font = &look.font;
                Ok(match name {
                    "" | "name" => font.name.as_str().into(),
                    "size" => Value::Currency((f64::from(font.size) * 10_000.0) as i64),
                    "bold" => font.is_bold().into(),
                    "italic" => font.is_italic.into(),
                    "underline" => font.is_underlined.into(),
                    "strikethrough" | "strikethru" => font.is_struck.into(),
                    "weight" => Value::Integer(font.weight as i16),
                    "charset" => Value::Integer(font.char_set.into()),
                    _ => return Err(Fault::new(438)),
                })
            }),
            Piece::Picture(_) => match name {
                "" | "handle" => Ok(Value::Long(1)),
                "type" => Ok(Value::Integer(1)),
                _ => Err(Fault::new(438)),
            },
        }
    }

    pub fn piece_put(
        &mut self,
        state: &Rc<FormState>,
        piece: &Piece,
        name: &str,
        args: &Args,
        value: Value,
    ) -> Res<()> {
        match piece {
            Piece::Control(at) => {
                if state.parts.borrow()[*at as usize].is_removed {
                    return Err(Fault::new(424));
                }
                self.control_put(state, *at, name, args, value)
            }
            Piece::Font(at) => {
                let value = self.plain(value)?;
                let name = if name.is_empty() { "name" } else { name };
                if state.look(*at, |look| font_put(look, name, &value))? {
                    Ok(())
                } else {
                    Err(Fault::new(438))
                }
            }
            Piece::Tab(at, tab) => {
                let value = self.plain(value)?;
                tab_put(state, *at, tab, name, &value)
            }
            _ => Err(Fault::new(438)),
        }
    }

    /// What For Each goes through.
    pub fn piece_items(&mut self, state: &Rc<FormState>, piece: &Piece) -> Res<Vec<Value>> {
        let controls = |list: Vec<u32>| {
            let list = list.into_iter();
            Ok(list.map(|at| object(state, Piece::Control(at))).collect())
        };
        match piece {
            Piece::Controls(inside) => controls(state.listed(*inside)),
            Piece::Pages(at) => controls(state.children(Some(*at))),
            Piece::Tabs(at) => match &state.parts.borrow()[*at as usize].control.kind {
                ControlKind::TabStrip(strip) => {
                    let names = strip.tabs.iter().map(|t| t.name.clone());
                    Ok(names.map(|n| object(state, Piece::Tab(*at, n))).collect())
                }
                _ => Err(Fault::new(438)),
            },
            _ => Err(Fault::new(438)),
        }
    }

    fn controls_get(
        &mut self,
        state: &Rc<FormState>,
        inside: Option<u32>,
        name: &str,
        args: &Args,
    ) -> Res {
        let none =
            |name: &str| Fault::with(-2_147_024_809, format!("There is no control \"{name}\"."));
        match name {
            "count" => Ok(state.listed(inside).len().into()),
            "" | "item" => {
                let [index] = args.bind(["varg"])?;
                let index = self.plain(index)?;
                if index.is_missing() {
                    return Ok(object(state, Piece::Controls(inside)));
                }
                let listed = state.listed(inside);
                let found = match &index {
                    Value::Text(text) => {
                        let at = state.named(&text.to_lowercase());
                        at.filter(|at| listed.contains(at))
                            .ok_or_else(|| none(text))?
                    }
                    index => {
                        let at = usize::try_from(to_long(index)?).ok();
                        let at = at.and_then(|at| listed.get(at).copied());
                        at.ok_or_else(|| Fault::new(9))?
                    }
                };
                Ok(object(state, Piece::Control(found)))
            }
            "add" => {
                let [class, name, visible] = args.bind(["bstrprogid", "name", "visible"])?;
                let class = to_text(&self.plain(class)?)?.to_string();
                let name = self.plain(name)?;
                let plain = class.split('.').nth(1).unwrap_or_default().to_owned();
                let name = if name.is_missing() {
                    state.free_name(&plain)
                } else {
                    to_text(&name)?.to_string()
                };
                if name.is_empty() || state.named(&name.to_lowercase()).is_some() {
                    return Err(Fault::with(
                        -2_147_221_477,
                        format!("The form already has a control \"{name}\"."),
                    ));
                }
                let Some(mut control) = new_control(&class, &name) else {
                    return self.refuse(&format!("add controls of the class {class}"));
                };
                control.is_visible = visible.is_missing() || to_bool(&self.plain(visible)?)?;
                let has_pages = matches!(control.kind, ControlKind::MultiPage(_));
                let siblings = state.children(inside).len();
                control.tab_index = i16::try_from(siblings).unwrap_or(i16::MAX);
                let at = state
                    .add(control, inside)
                    .ok_or_else(|| Fault::limit("The form has too many controls."))?;
                state.parts.borrow_mut()[at as usize].is_added = true;
                if has_pages {
                    // It comes with two pages.
                    self.add_page(state, at, None)?;
                    self.add_page(state, at, None)?;
                }
                let control = object(state, Piece::Control(at));
                let given = super::super::value::Variable::new(
                    control.clone(),
                    super::super::value::Type::Variant,
                );
                self.form_event(state, inside, "addcontrol", &[given])?;
                Ok(control)
            }
            "remove" => {
                let [index] = args.bind(["varg"])?;
                let index = self.plain_name(index)?;
                let Value::Object(control) =
                    self.controls_get(state, inside, "item", &Args::new(vec![index]))?
                else {
                    return Err(Fault::new(51));
                };
                let Content::Form(_, Piece::Control(at)) = &control.content else {
                    return Err(Fault::new(51));
                };
                if !state.parts.borrow()[*at as usize].is_added {
                    return Err(Fault::with(
                        444,
                        "Only controls that a macro added can be removed.",
                    ));
                }
                state.remove(*at);
                Ok(Value::Empty)
            }
            "clear" => {
                for at in state.listed(inside) {
                    if state.parts.borrow()[at as usize].is_added {
                        state.remove(at);
                    }
                }
                Ok(Value::Empty)
            }
            _ => Err(Fault::new(438)),
        }
    }

    /// The name of a control that is given itself, or what is given instead.
    fn plain_name(&mut self, value: Value) -> Res {
        if let Value::Object(object) = &value
            && let Content::Form(state, Piece::Control(at)) = &object.content
        {
            return Ok(state.parts.borrow()[*at as usize]
                .control
                .name
                .as_str()
                .into());
        }
        self.plain(value)
    }

    fn add_page(&mut self, state: &Rc<FormState>, at: u32, name: Option<String>) -> Res<u32> {
        let name = name.unwrap_or_else(|| state.free_name("Page"));
        let mut page = Control::new(&name, ControlKind::Page(Page::default()));
        page.caption.clone_from(&name);
        {
            let mut parts = state.parts.borrow_mut();
            let pages = &mut parts[at as usize].control;
            (page.width, page.height) = (pages.width, pages.height);
            if let ControlKind::MultiPage(own) = &mut pages.kind {
                own.tabs.selected.get_or_insert(0);
            }
        }
        let page = state.add(page, Some(at));
        let page = page.ok_or_else(|| Fault::limit("The form has too many controls."))?;
        state.parts.borrow_mut()[page as usize].is_added = true;
        Ok(page)
    }

    fn tabs_get(
        &mut self,
        state: &Rc<FormState>,
        list: &Piece,
        at: u32,
        name: &str,
        args: &Args,
    ) -> Res {
        let is_pages = matches!(list, Piece::Pages(_));
        let all = self.piece_items(state, list)?;
        let place = |machine: &mut Self, index: Value| -> Res<usize> {
            let index = machine.plain_name(index)?;
            let found = match &index {
                Value::Text(text) => {
                    let parts = state.parts.borrow();
                    let is_it = |name: &str| name.eq_ignore_ascii_case(text);
                    match &parts[at as usize].control.kind {
                        ControlKind::TabStrip(strip) => {
                            strip.tabs.iter().position(|t| is_it(&t.name))
                        }
                        _ => {
                            let pages = state.children(Some(at));
                            let mut pages = pages.iter();
                            pages.position(|p| is_it(&parts[*p as usize].control.name))
                        }
                    }
                }
                index => usize::try_from(to_long(index)?).ok(),
            };
            found
                .filter(|i| *i < all.len())
                .ok_or_else(|| Fault::new(9))
        };
        match name {
            "count" => Ok(all.len().into()),
            "" | "item" => {
                let [index] = args.bind(["varg"])?;
                let place = place(self, index)?;
                Ok(all[place].clone())
            }
            "add" => {
                let [name, caption, _] = args.bind(["bstrname", "bstrcaption", "lindex"])?;
                let (name, caption) = (self.plain(name)?, self.plain(caption)?);
                let name = match name {
                    Value::Missing => None,
                    name => Some(to_text(&name)?.to_string()),
                };
                let caption = match caption {
                    Value::Missing => None,
                    caption => Some(to_text(&caption)?.to_string()),
                };
                if is_pages {
                    if let Some(name) = &name
                        && state.named(&name.to_lowercase()).is_some()
                    {
                        return Err(Fault::new(457));
                    }
                    let page = self.add_page(state, at, name)?;
                    if let Some(caption) = caption {
                        state.parts.borrow_mut()[page as usize].control.caption = caption;
                    }
                    return Ok(object(state, Piece::Control(page)));
                }
                let mut parts = state.parts.borrow_mut();
                let ControlKind::TabStrip(strip) = &mut parts[at as usize].control.kind else {
                    return Err(Fault::new(438));
                };
                if strip.tabs.len() >= MAX_CONTROLS {
                    return Err(Fault::limit("The form has too many tabs."));
                }
                let name = name.unwrap_or_else(|| format!("Tab{}", strip.tabs.len() + 1));
                let mut tab = Tab::new(&name);
                tab.caption = caption.unwrap_or_else(|| name.clone());
                strip.tabs.push(tab);
                strip.look.selected.get_or_insert(0);
                Ok(object(state, Piece::Tab(at, name)))
            }
            "remove" => {
                let [index] = args.bind(["varg"])?;
                let place = place(self, index)?;
                if is_pages {
                    if let Some(page) = state.children(Some(at)).get(place) {
                        state.remove(*page);
                    }
                } else if let ControlKind::TabStrip(strip) =
                    &mut state.parts.borrow_mut()[at as usize].control.kind
                {
                    strip.tabs.remove(place);
                }
                keep_selected(state, at);
                Ok(Value::Empty)
            }
            "clear" => {
                for page in state.children(Some(at)) {
                    state.remove(page);
                }
                if let ControlKind::TabStrip(strip) =
                    &mut state.parts.borrow_mut()[at as usize].control.kind
                {
                    strip.tabs.clear();
                }
                keep_selected(state, at);
                Ok(Value::Empty)
            }
            // `MultiPage1.Pages.Page2`
            _ => match place(self, name.into()) {
                Ok(place) => Ok(all[place].clone()),
                Err(_) => Err(Fault::new(438)),
            },
        }
    }
}

/// Keeps one of the tabs that are left open.
fn keep_selected(state: &FormState, at: u32) {
    let count = state.tab_count(at);
    let mut parts = state.parts.borrow_mut();
    let selected = match &mut parts[at as usize].control.kind {
        ControlKind::MultiPage(pages) => &mut pages.tabs.selected,
        ControlKind::TabStrip(strip) => &mut strip.look.selected,
        _ => return,
    };
    *selected = selected
        .map(|s| s.min(count.saturating_sub(1)))
        .filter(|_| count > 0);
}

fn with_tab<R>(
    state: &FormState,
    at: u32,
    name: &str,
    work: impl FnOnce(usize, &mut Tab) -> Res<R>,
) -> Res<R> {
    let mut parts = state.parts.borrow_mut();
    if let ControlKind::TabStrip(strip) = &mut parts[at as usize].control.kind {
        let mut tabs = strip.tabs.iter_mut().enumerate();
        if let Some((place, tab)) = tabs.find(|(_, t)| t.name.eq_ignore_ascii_case(name)) {
            return work(place, tab);
        }
    }
    Err(Fault::new(424))
}

fn tab_get(state: &FormState, at: u32, tab: &str, name: &str) -> Res {
    with_tab(state, at, tab, |place, tab| {
        Ok(match name {
            "" | "caption" => tab.caption.as_str().into(),
            "name" => tab.name.as_str().into(),
            "index" => place.into(),
            "tag" => tab.tag.as_str().into(),
            "controltiptext" => tab.control_tip.as_str().into(),
            "visible" => tab.is_visible.into(),
            "enabled" => tab.is_enabled.into(),
            _ => return Err(Fault::new(438)),
        })
    })
}

fn tab_put(state: &FormState, at: u32, tab: &str, name: &str, value: &Value) -> Res<()> {
    with_tab(state, at, tab, |_, tab| {
        let text = || to_text(value).map(|t| t.to_string());
        match name {
            "" | "caption" => tab.caption = text()?,
            "tag" => tab.tag = text()?,
            "controltiptext" => tab.control_tip = text()?,
            "visible" => tab.is_visible = to_bool(value)?,
            "enabled" => tab.is_enabled = to_bool(value)?,
            _ => return Err(Fault::new(438)),
        }
        Ok(())
    })
}

impl Piece {
    /// The name of the type, as TypeName gives it.
    pub fn type_name(&self, state: &FormState) -> String {
        match self {
            Self::Control(at) => {
                let parts = state.parts.borrow();
                parts[*at as usize].control.kind.type_name().to_owned()
            }
            Self::Controls(_) => "Controls".into(),
            Self::Pages(_) => "Pages".into(),
            Self::Tabs(_) => "Tabs".into(),
            Self::Tab(..) => "Tab".into(),
            Self::Font(_) => "Font".into(),
            Self::Picture(_) => "Picture".into(),
        }
    }

    /// Whether it is of a type, by its name in lower case.
    pub fn is_a(&self, state: &FormState, name: &str) -> bool {
        match (self, name) {
            (_, "object") | (Self::Control(_), "control") => true,
            (Self::Font(_), "stdfont" | "newfont") => true,
            _ => self.type_name(state).eq_ignore_ascii_case(name),
        }
    }
}
