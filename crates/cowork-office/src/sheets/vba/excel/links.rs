//! Links on cells and on shapes.
//!
//! A macro can follow a link to a place in the workbook. Addresses are only read and written.

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};

/// Splits a link into the address and the place in it. A place in this workbook has no address.
fn split(link: &str) -> (&str, &str) {
    link.split_once('#').unwrap_or((link, ""))
}

fn joined(address: &str, place: &str) -> String {
    match place {
        "" => address.to_owned(),
        place => format!("{address}#{place}"),
    }
}

/// Changes one part of a link, by the name of the member that has it.
fn changed(link: &str, name: &str, value: &str) -> String {
    let (address, place) = split(link);
    match name {
        "address" => joined(value, place),
        _ => joined(address, value),
    }
}

impl Machine<'_> {
    fn links_on(&mut self, sheet: u32, range: Option<&Range>) -> Res<Vec<Area>> {
        let areas = match range {
            Some(range) => range.all()?,
            None => vec![Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1))],
        };
        let links = self.excel.book.sheet(sheet)?.links.iter().map(|l| l.0);
        Ok(links
            .filter(|l| areas.iter().any(|a| a.intersect(*l).is_some()))
            .collect())
    }

    pub(super) fn links_get(
        &mut self,
        sheet: u32,
        range: Option<&Range>,
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "count" => Ok(self.links_on(sheet, range)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let links = self.links_on(sheet, range)?;
                let at = match &index {
                    Value::Text(text) => {
                        let mut found = None;
                        for (i, area) in links.iter().enumerate() {
                            let shown = self.link_get(sheet, *area, "name", &Args::default())?;
                            if to_text(&shown)?.eq_ignore_ascii_case(text) {
                                found = Some(i);
                                break;
                            }
                        }
                        found
                    }
                    index => usize::try_from(to_long(index)? - 1).ok(),
                };
                let area = at.and_then(|i| links.get(i));
                let area = *area.ok_or_else(|| Fault::with(9, "There is no such link."))?;
                object(Thing::Feature(Feature::Link(sheet, area)))
            }
            "add" => self.add_link(args),
            "delete" => {
                for area in self.links_on(sheet, range)? {
                    let range = self.excel.book.name(sheet, area)?;
                    self.excel
                        .book
                        .apply(json!({"op": "link", "range": range, "address": null}))?;
                }
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    fn add_link(&mut self, args: &Args) -> Res {
        let [anchor, address, place, tip, text] = args.bind([
            "anchor",
            "address",
            "subaddress",
            "screentip",
            "texttodisplay",
        ])?;
        let Value::Object(anchor) = &anchor else {
            return Err(Fault::new(13));
        };
        let mut target = match address.is_missing() {
            true => String::new(),
            false => self.text(&address)?,
        };
        if !place.is_missing() {
            target = joined(&target, &self.text(&place)?);
        }
        match anchor.as_excel() {
            Some(Thing::Range(anchor)) => {
                let area = anchor.first()?;
                let mut op = json!({
                    "op": "link", "range": self.excel.book.name(anchor.sheet, area)?, "address": target,
                });
                for (key, value) in [("tip", &tip), ("text", &text)] {
                    if !value.is_missing() {
                        op[key] = self.text(value)?.into();
                    }
                }
                self.excel.book.apply(op)?;
                object(Thing::Feature(Feature::Link(anchor.sheet, area)))
            }
            Some(Thing::Feature(Feature::Shape(at))) => {
                self.change_shape(*at, "link", target.into())?;
                if !tip.is_missing() {
                    let tip = self.text(&tip)?;
                    self.change_shape(*at, "link_tip", tip.into())?;
                }
                object(Thing::Feature(Feature::ShapeLink(*at)))
            }
            _ => Err(Fault::excel("Only cells and shapes can get a link here.")),
        }
    }

    /// Goes to a place in the workbook.
    fn follow(&mut self, link: &str) -> Res {
        let (address, place) = split(link);
        if !address.is_empty() {
            return self.refuse("open pages and files (Hyperlink.Follow)");
        }
        let found = self.sheet_range(self.excel.active, place)?;
        let range = self.range_argument(&found)?;
        self.select(&range)
    }

    pub(super) fn link_get(&mut self, sheet: u32, area: Area, name: &str, args: &Args) -> Res {
        let model = self.excel.book.sheet(sheet)?;
        let link = model.links.iter().find(|l| l.0.intersect(area).is_some());
        let link = link.map(|l| l.1.clone());
        let link = link.ok_or_else(|| Fault::with(424, "The link was deleted."))?;
        let (address, place) = split(&link);
        match name {
            "address" => Ok(address.into()),
            "subaddress" => Ok(place.into()),
            "screentip" => {
                let tip = model.link_tips.iter().find(|t| t.0 == area);
                Ok(tip.map_or("", |t| &*t.1).into())
            }
            "" | "name" | "texttodisplay" => {
                let cell = model.cell(area.top, area.left).cloned();
                let shown = cell.map(|c| self.excel.book.model.shown(&c).text);
                Ok(shown.unwrap_or_default().into())
            }
            "type" => Ok(Value::Long(0)),
            "range" => Ok(self.excel.range(sheet, vec![area], By::Cells)),
            "parent" => object(Thing::Sheet(sheet)),
            "delete" => {
                let range = self.excel.book.name(sheet, area)?;
                self.excel
                    .book
                    .apply(json!({"op": "link", "range": range, "address": null}))?;
                Ok(Value::Empty)
            }
            "follow" => {
                args.all();
                self.follow(&link)
            }
            "addtofavorites" | "createnewdocument" => {
                self.refuse(&format!("use the internet (Hyperlink.{name})"))
            }
            _ => no_member(),
        }
    }

    pub(super) fn link_put(
        &mut self,
        sheet: u32,
        area: Area,
        name: &str,
        value: &Value,
    ) -> Res<()> {
        let model = self.excel.book.sheet(sheet)?;
        let link = model.links.iter().find(|l| l.0.intersect(area).is_some());
        let link = link.map(|l| l.1.clone());
        let link = link.ok_or_else(|| Fault::with(424, "The link was deleted."))?;
        let tip = model.link_tips.iter().find(|t| t.0 == area);
        let mut op = json!({"op": "link", "address": link, "tip": tip.map(|t| t.1.clone())});
        let text = self.text(value)?;
        match name {
            "address" | "subaddress" => op["address"] = changed(&link, name, &text).into(),
            "screentip" => op["tip"] = text.into(),
            "texttodisplay" => op["text"] = text.into(),
            _ => return no_member(),
        }
        op["range"] = self.excel.book.name(sheet, area)?.into();
        self.excel.book.apply(op)
    }

    pub(super) fn shape_link_get(&mut self, at: usize, name: &str) -> Res {
        let link = self.drawing_of(at)?.setup.link;
        let (link, tip) = link.ok_or_else(|| Fault::excel("The shape has no link."))?;
        let (address, place) = split(&link);
        match name {
            "address" => Ok(address.into()),
            "subaddress" => Ok(place.into()),
            "screentip" => Ok(tip.into()),
            "type" => Ok(Value::Long(1)),
            "shape" | "parent" => object(Thing::Feature(Feature::Shape(at))),
            "delete" => {
                self.change_shape(at, "link", Json::Null)?;
                Ok(Value::Empty)
            }
            "follow" => self.follow(&link),
            _ => no_member(),
        }
    }

    pub(super) fn shape_link_put(&mut self, at: usize, name: &str, value: &Value) -> Res<()> {
        let link = self.drawing_of(at)?.setup.link;
        let (link, tip) = link.ok_or_else(|| Fault::excel("The shape has no link."))?;
        let text = self.text(value)?;
        let (link, tip) = match name {
            "address" | "subaddress" => (changed(&link, name, &text), tip),
            "screentip" => (link, text),
            _ => return no_member(),
        };
        self.change_shape(at, "link", link.into())?;
        self.change_shape(at, "link_tip", tip.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_have_an_address_and_a_place() {
        assert_eq!(split("#Data!A1"), ("", "Data!A1"));
        assert_eq!(
            split("https://example.com/a#b"),
            ("https://example.com/a", "b")
        );
        assert_eq!(changed("#Data!A1", "subaddress", "Other!B2"), "#Other!B2");
        assert_eq!(
            changed("https://a.b", "address", "https://c.d"),
            "https://c.d"
        );
    }
}
