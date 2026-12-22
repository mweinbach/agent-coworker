//! Opens the link of a cell: a place in the workbook, or a page or address outside of it.

use cowork_office::sheets::model::Area;
use rune::Tx;

use super::{SheetView, view, view_mut};
use crate::actions::{Action, NativeAction};
use crate::state::AppState;

impl SheetView {
    /// Where the link of the cell in use goes.
    pub(super) fn link(&self) -> Option<&str> {
        let (row, col) = self.cursor;
        let mut links = self.sheet().links.iter();
        let link = links.find(|(area, _)| area.contains(row, col));
        link.map(|(_, target)| target.as_str())
    }

    /// The sheet and the cells that a link in this workbook names.
    fn target(&self, place: &str) -> Option<(usize, Area)> {
        let name = place.trim();
        let mut names = self.book.names.iter();
        let named = names.find(|n| n.name.eq_ignore_ascii_case(name));
        let place = named.map_or(name, |n| n.formula.trim_start_matches('='));
        let Some((sheet, cells)) = place.rsplit_once('!') else {
            return Some((self.index(), Area::parse(place)?));
        };
        let sheet = sheet.trim_matches('\'').replace("''", "'");
        Some((self.book.sheet_index(&sheet)?, Area::parse(cells)?))
    }
}

/// Follows the link of the cell in use, and tells the macros of the workbook when they are on.
pub(super) fn follow(s: &mut AppState, _: &mut Tx) {
    let Some(v) = view(s) else { return };
    let Some(link) = v.link().map(str::to_owned) else {
        return;
    };
    let cell = v.cursor;
    if let Some(place) = link.strip_prefix('#') {
        let target = v.target(place);
        let Some(v) = view_mut(s) else { return };
        let Some((sheet, area)) = target else {
            v.error = Some(format!("The place {place:?} of this link does not exist."));
            return;
        };
        v.tell_link(cell);
        if sheet != v.index() {
            v.show_sheet(sheet);
        }
        v.choose((area.top, area.left), (area.bottom, area.right));
        v.reveal((area.top, area.left));
        return;
    }
    if let Some(v) = view_mut(s) {
        v.tell_link(cell);
    }
    s.dispatch(Action::Native(NativeAction::OpenExternalUrl(link)));
}
