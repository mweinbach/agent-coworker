//! A visible selection can be added to a chat draft. Writes always use the
//! version captured when the user selected the cell, even across file watches.
use rune::{El, TextEdit, col, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::{SpreadsheetPreviewData, SpreadsheetSheetData, active_sheet_on_app};
use crate::actions::{Action, ChatAction, NativeAction};
use crate::state::{AppState, FilePreviewState};
use crate::theme::ThemeTokens;
use crate::views::base::{FilledField, primary_button, secondary_button};
use crate::views::preview::decoder::excel_column_name;

const PATCH: &str = "cowork/workspace/spreadsheet/patch";
const MAX_CONTEXT_CHARS: usize = 6000;

type Coord = (usize, usize);

pub(in crate::views::preview) struct SheetEditor {
    workspace: String,
    path: String,
    sheet: String,
    extending: bool,
    pub(super) shift_pressed: bool,
    anchor: Coord,
    end: Coord,
    address: String,
    original: String,
    input: TextEdit,
    version: Option<Value>,
    pending: Option<u64>,
    error: Option<String>,
    xlsx: bool,
}

impl SheetEditor {
    fn bounds(&self) -> (Coord, Coord) {
        let ((r, c), (y, x)) = (self.anchor, self.end);
        ((r.min(y), c.min(x)), (r.max(y), c.max(x)))
    }

    pub(super) fn contains(&self, r: usize, c: usize) -> bool {
        let ((top, left), (bottom, right)) = self.bounds();
        (top..=bottom).contains(&r) && (left..=right).contains(&c)
    }

    pub(super) fn blocks_navigation(&self) -> bool {
        self.pending.is_some() || self.dirty()
    }

    fn dirty(&self) -> bool {
        self.input.text != self.original
    }

    fn patch(&self, cwd: &str) -> Option<Value> {
        let version = self.version.as_ref()?;
        if !self.dirty() || self.anchor != self.end || self.pending.is_some() {
            return None;
        }
        let mut op = json!({"type":"cell","address":self.address,"rawInput":self.input.text});
        if self.xlsx {
            op["sheetName"] = json!(self.sheet);
        }
        Some(json!({"cwd":cwd,"path":self.path,"operations":[op],"expectedFileVersion":version}))
    }

    fn context(&self, sheet: &SpreadsheetSheetData) -> String {
        let mut prompt = format!(
            "Please analyze the selection {} in sheet {:?} of {:?}.\n",
            self.address, self.sheet, self.path
        );
        // Keep the draft bounded even when selecting an entire large sheet.
        let ((top, left), (bottom, right)) = self.bounds();
        let mut left_chars = MAX_CONTEXT_CHARS;
        for r in top..=bottom {
            for c in left..=right {
                let raw = value(sheet, (r, c));
                let part = raw.chars().take(left_chars).collect::<String>();
                left_chars = left_chars.saturating_sub(part.chars().count() + 1);
                prompt.push_str(&part);
                if left_chars == 0 {
                    prompt.push_str("\n[Selection excerpt truncated]");
                    return prompt;
                }
                prompt.push(if c == right { '\n' } else { '\t' });
            }
        }
        prompt
    }
}

fn address(sheet: &SpreadsheetSheetData, (r, c): Coord) -> String {
    format!(
        "{}{}",
        excel_column_name(c + sheet.start_col),
        r + sheet.start_row + 1
    )
}
fn value(sheet: &SpreadsheetSheetData, (r, c): Coord) -> &str {
    sheet
        .rows
        .get(r)
        .and_then(|row| row.get(c))
        .map(String::as_str)
        .unwrap_or_default()
}

pub(super) fn can_change_selection(s: &mut AppState) -> bool {
    if let Some(e) = &mut s.preview_ui.sheet_editor
        && e.blocks_navigation()
    {
        if e.pending.is_none() {
            e.error = Some("Save or discard your edit before changing the selection.".into());
        }
        return false;
    }
    true
}

pub(super) fn select(s: &mut AppState, r: usize, c: usize, extend: bool) {
    if !can_change_selection(s) {
        return;
    }
    let old = &s.preview_ui.sheet_editor;
    let end = (r, c);
    let anchor = old
        .as_ref()
        .filter(|e| extend || e.extending || e.shift_pressed)
        .map(|e| e.anchor)
        .unwrap_or(end);
    let Some(preview) = s.active_file_preview.as_ref() else {
        return;
    };
    let (Some(sheet), Some(data)) = (active_sheet_on_app(s), preview.spreadsheet.as_ref()) else {
        return;
    };
    if r >= sheet.rows.len() || c >= sheet.headers.len() {
        return;
    }
    let start = (anchor.0.min(r), anchor.1.min(c));
    let finish = (anchor.0.max(r), anchor.1.max(c));
    let mut label = address(sheet, start);
    if start != finish {
        label.push(':');
        label.push_str(&address(sheet, finish));
    }
    let original = sheet
        .raw_inputs
        .get(&label)
        .map(String::as_str)
        .unwrap_or_else(|| value(sheet, end));
    s.preview_ui.sheet_editor = Some(SheetEditor {
        workspace: preview.workspace_id.clone(),
        path: preview.path.clone(),
        sheet: sheet.name.clone(),
        extending: false,
        shift_pressed: false,
        anchor,
        end,
        address: label,
        input: TextEdit::new(original),
        original: original.to_owned(),
        version: data
            .file_version
            .clone()
            .filter(|v| v.is_object() && matches!(data.format.as_str(), "CSV" | "XLSX")),
        xlsx: data.format == "XLSX",
        pending: None,
        error: None,
    });
    s.preview_ui.table_rev = s.preview_ui.table_rev.wrapping_add(1);
}

fn clear(s: &mut AppState) {
    s.preview_ui.sheet_editor = None;
    s.preview_ui.table_rev = s.preview_ui.table_rev.wrapping_add(1);
}

fn save(s: &mut AppState) {
    let Some(e) = &s.preview_ui.sheet_editor else {
        return;
    };
    let Some(ws) = s.workspaces.iter().find(|w| w.id == e.workspace) else {
        return;
    };
    let Some(params) = e.patch(&ws.path) else {
        return;
    };
    let workspace = ws.id.clone();
    let id = s.send_ws_request(&workspace, PATCH, params, false);
    if let Some(e) = &mut s.preview_ui.sheet_editor {
        e.pending = Some(id);
        e.error = None;
    }
}

fn ask(s: &mut AppState) {
    let (Some(e), Some(sheet)) = (&s.preview_ui.sheet_editor, active_sheet_on_app(s)) else {
        return;
    };
    if !s.active_workspace().is_some_and(|w| w.id == e.workspace) {
        return;
    }
    let mut draft = s.composer_edit.text.clone();
    if !draft.trim().is_empty() {
        draft.push_str("\n\n");
    }
    draft.push_str(&e.context(sheet));
    s.dispatch(Action::Chat(ChatAction::SetComposerDraftText {
        key: s.composer_key(),
        text: draft,
    }));
    s.shell_ui.preview_maximized = false;
}

impl AppState {
    pub(crate) fn handle_spreadsheet_response(
        &mut self,
        ws: &str,
        id: u64,
        method: &str,
        result: Result<&Value, &str>,
    ) -> bool {
        if method != PATCH {
            return false;
        }
        let Some(e) = self
            .preview_ui
            .sheet_editor
            .as_mut()
            .filter(|e| e.workspace == ws && e.pending == Some(id))
        else {
            return true;
        };
        e.pending = None;
        let error = match result {
            Ok(v) if v["ok"] == true => None,
            Ok(v) => Some(
                v["error"]["message"]
                    .as_str()
                    .unwrap_or("Unable to save this cell."),
            ),
            Err(m) => Some(m),
        };
        if let Some(message) = error {
            e.error = Some(message.chars().take(400).collect());
        } else {
            let path = e.path.clone();
            clear(self);
            if self
                .active_file_preview
                .as_ref()
                .is_some_and(|p| p.workspace_id == ws && p.path == path)
            {
                self.dispatch(Action::Native(NativeAction::LoadFilePreview {
                    workspace_id: ws.to_owned(),
                    path,
                }));
            }
        }
        true
    }
}

pub(super) fn toolbar(
    s: &AppState,
    preview: &FilePreviewState,
    data: &SpreadsheetPreviewData,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let e = s.preview_ui.sheet_editor.as_ref()?;
    let pending = e.pending.is_some();
    let mut bar = row()
        .w_full()
        .min_w(0.)
        .flex_wrap()
        .center_y()
        .gap(6.)
        .child(
            text(e.address.clone())
                .font(t.code)
                .color(t.text_base)
                .help("Shift-click another cell to select a range"),
        );
    if e.anchor == e.end && e.version.is_some() {
        bar = bar
            .child(
                col().min_w(90.).grow(1.).shrink().child(
                    FilledField::new(&e.input)
                        .label(format!("Value of {}", e.address))
                        .placeholder("Cell value")
                        .disabled(pending)
                        .on_edit(|s: &mut AppState| {
                            &mut s
                                .preview_ui
                                .sheet_editor
                                .as_mut()
                                .expect("editor is mounted")
                                .input
                        })
                        .on_submit(|s, _| save(s))
                        .build(k, t),
                ),
            )
            .child(
                primary_button(if pending { "Saving…" } else { "Save" })
                    .disabled(pending || !e.dirty())
                    .on_press(save)
                    .build(k),
            );
    }
    bar = bar
        .child(
            secondary_button(if e.extending { "Cancel range" } else { "Range" })
                .disabled(pending || e.dirty())
                .on_press(|s: &mut AppState| {
                    if let Some(e) = s.preview_ui.sheet_editor.as_mut() {
                        e.extending = !e.extending;
                        e.error = None;
                    }
                })
                .build(k),
        )
        .child(
            secondary_button("Ask agent")
                .disabled(
                    e.dirty()
                        || pending
                        || !s
                            .active_workspace()
                            .is_some_and(|w| w.id == preview.workspace_id),
                )
                .on_press_tx(|s: &mut AppState, tx| {
                    ask(s);
                    tx.focus("composer-input", false);
                })
                .build(k),
        )
        .child(
            secondary_button(if e.dirty() { "Discard" } else { "Done" })
                .disabled(pending)
                .on_press(clear)
                .build(k),
        );
    let mut root = col()
        .key("spreadsheet-edit")
        .w_full()
        .min_w(0.)
        .padding(8.)
        .gap(4.)
        .child(bar);
    let hint = e.error.as_deref().unwrap_or_else(|| {
        if e.version.is_some() && e.version != data.file_version {
            "The file changed on disk. Reselect the cell to edit the latest version."
        } else if e.extending {
            "Click the last cell of the range."
        } else if e.anchor != e.end {
            "Ask agent adds this range to your chat draft."
        } else {
            "Shift-click another cell to select a range."
        }
    });
    root = root.child(
        text(hint.to_owned())
            .font(t.caption)
            .color(if e.error.is_some() {
                t.text_base
            } else {
                t.text_muted
            })
            .wrap(),
    );
    Some(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WorkspaceRecord;
    use crate::views::preview::decode_spreadsheet_preview;
    use std::path::Path;

    fn sample() -> AppState {
        let mut data =
            decode_spreadsheet_preview(Path::new("totals.csv"), b"name,total\nAda,12\n", false)
                .unwrap();
        data.file_version = Some(json!({"fingerprint":"open-version"}));
        let mut state = AppState {
            active_workspace_id: Some("ws".into()),
            workspaces: vec![WorkspaceRecord {
                id: "ws".into(),
                path: "/ws".into(),
                ..Default::default()
            }],
            active_file_preview: Some(FilePreviewState {
                workspace_id: "ws".into(),
                path: "/ws/totals.csv".into(),
                spreadsheet: Some(data),
                ..Default::default()
            }),
            ..Default::default()
        };
        state.sync_preview_ui();
        state
    }

    #[test]
    fn shift_selection_creates_bounded_context_and_keeps_existing_draft() {
        let mut state = sample();
        state.composer_edit = TextEdit::new("My question");
        select(&mut state, 1, 1, false);
        select(&mut state, 0, 0, true);
        let e = state.preview_ui.sheet_editor.as_ref().unwrap();
        assert_eq!(e.address, "A1:B2");
        assert!(e.contains(0, 1) && !e.contains(0, 2));
        assert!(e.patch("/ws").is_none());
        ask(&mut state);
        assert!(state.composer_edit.text.starts_with("My question\n\n"));
        assert!(state.composer_edit.text.contains("A1:B2"));
        assert!(state.composer_edit.text.contains("name\ttotal\nAda\t12"));
    }

    #[test]
    fn file_watch_cannot_silently_rebase_an_edit_and_rpc_errors_keep_input() {
        let mut state = sample();
        select(&mut state, 1, 1, false);
        state.preview_ui.sheet_editor.as_mut().unwrap().input = TextEdit::new("27");
        state
            .active_file_preview
            .as_mut()
            .unwrap()
            .spreadsheet
            .as_mut()
            .unwrap()
            .file_version = Some(json!({"fingerprint":"external-edit"}));
        state.sync_preview_ui();
        let e = state.preview_ui.sheet_editor.as_ref().unwrap();
        let patch = e.patch("/ws").unwrap();
        assert_eq!(patch["expectedFileVersion"]["fingerprint"], "open-version");
        assert_eq!(
            patch["operations"],
            json!([{"type":"cell","address":"B2","rawInput":"27"}])
        );
        save(&mut state);
        let id = state
            .preview_ui
            .sheet_editor
            .as_ref()
            .unwrap()
            .pending
            .unwrap();
        state.handle_spreadsheet_response("other", id, PATCH, Ok(&json!({"ok":true})));
        assert!(
            state
                .preview_ui
                .sheet_editor
                .as_ref()
                .unwrap()
                .pending
                .is_some()
        );
        state.handle_spreadsheet_response(
            "ws",
            id,
            PATCH,
            Ok(&json!({"ok":false,"error":{"message":"File changed"}})),
        );
        let e = state.preview_ui.sheet_editor.as_ref().unwrap();
        assert_eq!(e.error.as_deref(), Some("File changed"));
        assert_eq!(e.input.text, "27");
        assert!(e.pending.is_none());
    }

    #[test]
    fn xlsx_edits_use_formula_source_and_absolute_coordinates() {
        let mut state = sample();
        let data = state
            .active_file_preview
            .as_mut()
            .unwrap()
            .spreadsheet
            .as_mut()
            .unwrap();
        data.format = "XLSX".into();
        let sheet = &mut data.sheets[0];
        sheet.start_row = 120;
        sheet.start_col = 26;
        sheet.raw_inputs.insert("AB122".into(), "=6+6".into());
        select(&mut state, 1, 1, false);
        let e = state.preview_ui.sheet_editor.as_mut().unwrap();
        assert_eq!(e.input.text, "=6+6");
        e.input = TextEdit::new("=7+7");
        let op = &e.patch("/ws").unwrap()["operations"][0];
        assert_eq!(op["sheetName"], "totals");
        assert_eq!(op["address"], "AB122");
        assert_eq!(op["rawInput"], "=7+7");
        save(&mut state);
        let id = state
            .preview_ui
            .sheet_editor
            .as_ref()
            .unwrap()
            .pending
            .unwrap();
        state.handle_spreadsheet_response("ws", id, PATCH, Ok(&json!({"ok":true})));
        assert!(state.preview_ui.sheet_editor.is_none());
    }

    #[test]
    fn clicking_a_virtualized_cell_opens_the_editor() {
        let mut rt = rune::Runtime::new(
            sample(),
            crate::views::preview::tests::render_preview_root,
            (620., 480.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let rect = rt
            .elements()
            .iter()
            .find(|e| e.text.as_deref() == Some("Ada"))
            .expect("grid text")
            .rect;
        let (x, y) = (rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert_eq!(
            rt.state.preview_ui.sheet_editor.as_ref().unwrap().address,
            "A2"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("spreadsheet-edit"))
        );

        // The key release may arrive before Rune presents the click frame.
        let rect = rt
            .elements()
            .iter()
            .find(|e| e.text.as_deref() == Some("total"))
            .unwrap()
            .rect;
        let (x, y) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
        rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
            shift: true,
            ..Default::default()
        }));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
        rt.frame(0.);
        assert_eq!(
            rt.state.preview_ui.sheet_editor.as_ref().unwrap().address,
            "A1:B2"
        );
    }
}
