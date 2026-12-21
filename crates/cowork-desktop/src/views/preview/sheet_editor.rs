//! A visible selection can be added to a chat draft. Writes always use the
//! version captured when the user selected the cell, even across file watches.
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row, text};
use rune_kit::{ControlSize, Kit, TextInput};
use serde_json::{Value, json};

use super::{SpreadsheetPreviewData, SpreadsheetSheetData, active_sheet_on_app};
use crate::actions::{Action, ChatAction, NativeAction};
use crate::state::{AppState, FilePreviewState};
use crate::theme::ThemeTokens;
use crate::views::base::{FilledInput, primary_button, secondary_button};
use crate::views::preview::decoder::excel_column_name;

const CELL_INPUT: &str = "spreadsheet-value";
const RANGE: &str = "spreadsheet-range";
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
    // Enter/Tab advance only after a successful write and a fresh native read.
    after_save: Option<Coord>,
    refreshing: bool,
    error: Option<String>,
    xlsx: bool,
}

impl SheetEditor {
    fn bounds(&self) -> (Coord, Coord) {
        let ((r, c), (y, x)) = (self.anchor, self.end);
        ((r.min(y), c.min(x)), (r.max(y), c.max(x)))
    }

    pub(super) fn active(&self, r: usize, c: usize) -> bool {
        self.end == (r, c)
    }

    pub(super) fn contains(&self, r: usize, c: usize) -> bool {
        let ((top, left), (bottom, right)) = self.bounds();
        (top..=bottom).contains(&r) && (left..=right).contains(&c)
    }

    pub(super) fn blocks_navigation(&self) -> bool {
        self.pending.is_some() || self.dirty()
    }

    fn editable(&self) -> bool {
        self.version.is_some() && self.anchor == self.end
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.refreshing
    }

    fn dirty(&self) -> bool {
        self.input.text != self.original
    }

    fn patch(&self, cwd: &str) -> Option<Value> {
        let version = self.version.as_ref()?;
        if !self.dirty() || self.anchor != self.end || self.busy() {
            return None;
        }
        let mut op = json!({"type":"cell","address":self.address,"rawInput":self.input.text});
        if self.xlsx {
            op["sheetName"] = json!(self.sheet);
        }
        Some(json!({"cwd":cwd,"path":self.path,"operations":[op],"expectedFileVersion":version}))
    }

    fn copy_text(&self, sheet: &SpreadsheetSheetData) -> String {
        let ((top, left), (bottom, right)) = self.bounds();
        let mut text = String::new();
        for r in top..=bottom {
            if r > top {
                text.push('\n');
            }
            for c in left..=right {
                if c > left {
                    text.push('\t');
                }
                // Copy the grid's displayed values, as a spreadsheet's TSV selection.
                // Raw formulas are still directly copyable in the formula bar.
                let raw = value(sheet, (r, c));
                if self.anchor != self.end && raw.contains(['\t', '\r', '\n', '"']) {
                    text.push('"');
                    text.push_str(&raw.replace('"', "\"\""));
                    text.push('"');
                } else {
                    text.push_str(raw);
                }
            }
        }
        text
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
    s.can_leave_sheet()
        && !s
            .preview_ui
            .sheet_editor
            .as_ref()
            .is_some_and(|e| e.refreshing)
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
    let mut input = TextEdit::new(original);
    input.set_selection(0, original.len());
    s.preview_ui.sheet_editor = Some(SheetEditor {
        workspace: preview.workspace_id.clone(),
        path: preview.path.clone(),
        sheet: sheet.name.clone(),
        extending: false,
        shift_pressed: false,
        anchor,
        end,
        address: label,
        input,
        original: original.to_owned(),
        version: data
            .file_version
            .clone()
            .filter(|v| v.is_object() && matches!(data.format.as_str(), "CSV" | "XLSX")),
        xlsx: data.format == "XLSX",
        pending: None,
        after_save: None,
        refreshing: false,
        error: None,
    });
    s.preview_ui.table_rev = s.preview_ui.table_rev.wrapping_add(1);
}

pub(super) fn focus_selection(s: &AppState, tx: &mut Tx) {
    if let Some(e) = &s.preview_ui.sheet_editor {
        let key = if e.editable() { CELL_INPUT } else { RANGE };
        if e.busy() {
            // Cancelled by any user interaction in the meantime. A late save
            // must never steal focus from the chat composer.
            tx.focus_when_shown(key, false);
        } else {
            tx.focus(key, false);
        }
    }
}

fn neighbor((row, col): Coord, rows: usize, cols: usize, ev: &KeyEvent) -> Coord {
    let last_row = rows.saturating_sub(1);
    let last_col = cols.saturating_sub(1);
    match ev.key {
        Key::Tab if ev.mods.shift && col == 0 && row > 0 => (row - 1, last_col),
        Key::Tab if !ev.mods.shift && col == last_col && row < last_row => (row + 1, 0),
        Key::Tab if ev.mods.shift => (row, col.saturating_sub(1)),
        Key::Enter if ev.mods.shift => (row.saturating_sub(1), col),
        Key::Right | Key::Tab => (row, (col + 1).min(last_col)),
        Key::Left => (row, col.saturating_sub(1)),
        Key::Up => (row.saturating_sub(1), col),
        Key::Down | Key::Enter => ((row + 1).min(last_row), col),
        _ => (row, col),
    }
}

fn copy_selection(s: &mut AppState, tx: &mut Tx) {
    if let (Some(e), Some(sheet)) = (&s.preview_ui.sheet_editor, active_sheet_on_app(s)) {
        tx.copy(e.copy_text(sheet));
    }
}

// This handler is scoped to the formula field or selected range, never chat or
// the surrounding window. Leave composition and ordinary text editing to Rune.
fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let (Some(e), Some(sheet)) = (&s.preview_ui.sheet_editor, active_sheet_on_app(s)) else {
        return false;
    };
    if e.busy() || e.input.is_composing() || ev.mods.alt {
        return false;
    }
    if !e.editable() && ev.is_command('c') && !ev.mods.shift {
        copy_selection(s, tx);
        return true;
    }
    if ev.is_command('s') && !ev.mods.shift && e.editable() {
        if e.dirty() {
            save_and_move(s, e.end);
            focus_selection(s, tx);
        }
        return true;
    }
    if ev.mods.ctrl || ev.mods.cmd || ev.mods.logo {
        return false;
    }
    let extend = match ev.key {
        Key::Escape => {
            if e.dirty() {
                let e = s.preview_ui.sheet_editor.as_mut().unwrap();
                e.input = TextEdit::new(&e.original);
                e.input.set_selection(0, e.original.len());
                e.error = None;
                focus_selection(s, tx);
            } else {
                clear(s);
                tx.blur();
            }
            return true;
        }
        Key::Function(2) if e.editable() => {
            let input = &mut s.preview_ui.sheet_editor.as_mut().unwrap().input;
            input.set_caret(input.text.len());
            return true;
        }
        Key::Enter | Key::Tab => false,
        Key::Left | Key::Right | Key::Up | Key::Down => {
            // After a click, typing replaces the cell and arrows navigate.
            // Inside an edit, arrows and Shift+arrows move the text caret.
            if e.editable() && (e.dirty() || e.input.range() != (0, e.input.text.len())) {
                return false;
            }
            ev.mods.shift
        }
        _ => return false,
    };
    let target = neighbor(e.end, sheet.rows.len(), sheet.headers.len(), ev);
    if e.dirty() {
        save_and_move(s, target);
    } else {
        select(s, target.0, target.1, extend);
    }
    focus_selection(s, tx);
    super::reveal_cell(s, target, tx);
    tx.settle();
    true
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

fn save_and_move(s: &mut AppState, target: Coord) {
    save(s);
    if let Some(e) = &mut s.preview_ui.sheet_editor
        && e.pending.is_some()
    {
        e.after_save = Some(target);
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
    pub(crate) fn sheet_has_edits(&self) -> bool {
        self.preview_ui
            .sheet_editor
            .as_ref()
            .is_some_and(SheetEditor::blocks_navigation)
    }

    pub(crate) fn can_leave_sheet(&mut self) -> bool {
        if let Some(e) = &mut self.preview_ui.sheet_editor
            && e.blocks_navigation()
        {
            if e.pending.is_none() && e.error.is_none() {
                e.error = Some("Save or discard your edit before leaving this cell.".into());
            }
            return false;
        }
        true
    }

    pub(crate) fn sync_sheet_selection(&mut self) {
        let Some(e) = &self.preview_ui.sheet_editor else {
            return;
        };
        if e.blocks_navigation() || self.active_file_preview_request_id.is_some() {
            return;
        }
        // Resolve against the freshly decoded workbook. Never reuse the old
        // fingerprint for the next edit, or advance to a different worksheet.
        let Some(preview) = self
            .active_file_preview
            .as_ref()
            .filter(|p| p.workspace_id == e.workspace && p.path == e.path && p.error.is_none())
        else {
            clear(self);
            return;
        };
        let Some(sheet) = active_sheet_on_app(self).filter(|sh| sh.name == e.sheet) else {
            clear(self);
            return;
        };
        if !e.refreshing {
            if e.version.is_some()
                && preview
                    .spreadsheet
                    .as_ref()
                    .is_none_or(|d| d.file_version != e.version)
            {
                clear(self);
            }
            return;
        }
        let target = e.after_save.unwrap_or(e.end);
        if target.0 >= sheet.rows.len() || target.1 >= sheet.headers.len() {
            clear(self);
            return;
        }
        clear(self);
        select(self, target.0, target.1, false);
    }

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
            e.after_save = None;
            e.error = Some(message.chars().take(400).collect());
        } else {
            let path = e.path.clone();
            let active = self
                .active_file_preview
                .as_ref()
                .is_some_and(|p| p.workspace_id == ws && p.path == path);
            if active && e.after_save.is_some() {
                e.refreshing = true;
                e.original.clone_from(&e.input.text);
            } else {
                clear(self);
            }
            if active {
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
    let mut root = col().w_full().min_w(0.).padding(8.).gap(4.);
    let Some(e) = &s.preview_ui.sheet_editor else {
        let sheet = active_sheet_on_app(s)?;
        if data.file_version.is_none() || sheet.rows.is_empty() || sheet.headers.is_empty() {
            return None;
        }
        // Reserve the formula bar's height before the first click. The cell the
        // pointer just landed on stays put, including in the middle of a sheet.
        let editable = matches!(data.format.as_str(), "CSV" | "XLSX");
        let hint = if editable {
            "Select a cell to edit its value"
        } else {
            "Read-only workbook"
        };
        return Some(
            root.key("spreadsheet-ready")
                .child(
                    row()
                        .h(32.)
                        .w_full()
                        .center_y()
                        .px(8.)
                        .radius(6.)
                        .fill(t.fill_soft)
                        .child(text(hint).font(t.body).color(t.text_muted).truncate()),
                )
                .child(
                    row().h(24.).w_full().center_y().child(
                        text("Shift-click another cell to copy a range or ask the agent.")
                            .font(t.caption)
                            .color(t.text_muted)
                            .truncate(),
                    ),
                ),
        );
    };
    let pending = e.busy();
    let mut bar = row()
        .w_full()
        .min_w(0.)
        .min_h(32.)
        .flex_wrap()
        .center_y()
        .gap(6.);
    if e.editable() {
        let field = TextInput::new(&e.input)
            .label(format!("Value of {}", e.address))
            .placeholder("Cell value")
            .on_edit(|s: &mut AppState| {
                if let Some(editor) = s.preview_ui.sheet_editor.as_mut() {
                    &mut editor.input
                } else {
                    &mut s.preview_ui.retired_field
                }
            })
            .on_change(|s: &mut AppState, _| {
                if let Some(e) = &mut s.preview_ui.sheet_editor {
                    e.error = None;
                }
            });
        bar = bar
            .child(
                text(e.address.clone())
                    .key("spreadsheet-address")
                    .font(t.code)
                    .color(t.text_base),
            )
            .child(
                col()
                    .key(CELL_INPUT)
                    .min_w(80.)
                    .grow(1.)
                    .shrink()
                    .on_key_preview(handle_key)
                    .child(
                        FilledInput::new(field, &e.input)
                            .disabled(pending)
                            .invalid(e.error.is_some())
                            .build(k, t),
                    ),
            )
            .child(
                primary_button(if pending { "Saving…" } else { "Save" })
                    .control_size(ControlSize::Small)
                    .disabled(pending || !e.dirty())
                    .on_press(save)
                    .build(k)
                    .key("spreadsheet-save"),
            );
    } else {
        bar = bar
            .child(
                text(e.address.clone())
                    .key(RANGE)
                    .font(t.code)
                    .color(t.text_base)
                    .focusable(true)
                    .on_key_preview(handle_key)
                    .label(format!("Selection {}", e.address)),
            )
            .child(
                // The grid clips long values, and these workbooks have no field to read them in.
                text(if e.anchor == e.end {
                    e.original.clone()
                } else {
                    String::new()
                })
                .key("spreadsheet-value")
                .font(t.body)
                .color(t.text_base)
                .truncate()
                .help(e.original.clone())
                .grow(1.)
                .min_w(0.),
            )
            .child(
                secondary_button("Copy")
                    .control_size(ControlSize::Small)
                    .on_press(copy_selection)
                    .build(k)
                    .key("spreadsheet-copy"),
            );
    }
    bar = bar.child(
        secondary_button(if e.dirty() { "Discard" } else { "Done" })
            .control_size(ControlSize::Small)
            .disabled(pending)
            .on_press(|s: &mut AppState| {
                let reload = s
                    .preview_ui
                    .sheet_editor
                    .as_ref()
                    .filter(|e| e.dirty())
                    .map(|e| (e.workspace.clone(), e.path.clone()));
                clear(s);
                // An external change may have arrived while we protected the draft.
                if let Some((workspace_id, path)) = reload {
                    s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                        workspace_id,
                        path,
                    }));
                }
            })
            .build(k)
            .key("spreadsheet-done"),
    );
    let hint = e.error.as_deref().unwrap_or_else(|| {
        if e.version.is_some() && e.version != data.file_version {
            "The file changed on disk. Discard this edit to load the latest version."
        } else if e.extending {
            "Click the last cell of the range."
        } else if e.anchor != e.end {
            "Copy the range or add it to a chat draft."
        } else if e.version.is_none() {
            "Read-only workbook"
        } else {
            "Enter moves down · Tab moves right · Esc cancels"
        }
    });
    let caption = text(hint.to_owned()).font(t.caption).grow(1.).min_w(0.);
    let status = row()
        .w_full()
        .min_w(0.)
        .min_h(24.)
        .center_y()
        .gap(6.)
        .child(if e.error.is_some() {
            caption.color(t.danger).wrap()
        } else {
            caption.color(t.text_muted).truncate().help(hint.to_owned())
        })
        .child(
            secondary_button(if e.extending { "Cancel range" } else { "Range" })
                .control_size(ControlSize::Mini)
                .disabled(pending || e.dirty())
                .on_press(|s: &mut AppState| {
                    if let Some(e) = s.preview_ui.sheet_editor.as_mut() {
                        e.extending = !e.extending;
                        e.error = None;
                    }
                })
                .build(k)
                .key("spreadsheet-extend")
                .help("Shift-click another cell to select a range"),
        )
        .child(
            secondary_button("Ask agent")
                .control_size(ControlSize::Mini)
                .disabled(
                    e.dirty()
                        || pending
                        || !s
                            .active_workspace()
                            .is_some_and(|w| w.id == preview.workspace_id),
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    ask(s);
                    tx.focus("composer-input", false);
                })
                .build(k)
                .key("spreadsheet-ask"),
        );
    root = root.key("spreadsheet-edit").child(bar).child(status);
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
    fn range_copy_keeps_multiline_values_and_tabs_in_their_original_cells() {
        let mut state = sample();
        select(&mut state, 0, 0, false);
        select(&mut state, 0, 1, true);
        let data = state
            .active_file_preview
            .as_mut()
            .unwrap()
            .spreadsheet
            .as_mut()
            .unwrap();
        let sheet = &mut data.sheets[0];
        sheet.rows[0] = vec!["a\nb".into(), "c\t\"d\"".into()];
        let e = state.preview_ui.sheet_editor.as_ref().unwrap();
        assert_eq!(e.copy_text(sheet), "\"a\nb\"\t\"c\t\"\"d\"\"\"");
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

    fn runtime(state: AppState, width: f32) -> rune::Runtime<AppState> {
        let mut rt = rune::Runtime::new(
            state,
            crate::views::preview::tests::render_preview_root,
            (width, 480.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        rt
    }

    fn key(rt: &mut rune::Runtime<AppState>, key: Key, shift: bool) {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods {
                shift,
                ..Default::default()
            },
        });
        rt.frame(0.);
    }

    fn editor(rt: &rune::Runtime<AppState>) -> &SheetEditor {
        rt.state.preview_ui.sheet_editor.as_ref().unwrap()
    }

    fn click(rt: &mut rune::Runtime<AppState>, value: &str) -> [f32; 4] {
        let rect = rt
            .elements()
            .iter()
            .find(|e| e.text.as_deref() == Some(value))
            .unwrap()
            .rect;
        let (x, y) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        rect
    }

    #[test]
    fn click_type_paste_and_escape_keep_grid_and_draft_in_place() {
        let mut rt = runtime(sample(), 330.);
        let rect = click(&mut rt, "Ada");
        let grid_value = rt
            .elements()
            .iter()
            .find(|e| e.text.as_deref() == Some("Ada") && e.rect[1] > 80.)
            .unwrap()
            .rect;
        assert!(
            (rect[1] - grid_value[1]).abs() < 1.,
            "formula bar must not push the grid down"
        );
        assert!(editor(&rt).input.focused);
        assert_eq!(editor(&rt).input.selected(), "Ada");
        let revision = rt.state.preview_ui.table_rev;
        rt.paste("Grace".to_owned());
        rt.frame(0.);
        assert_eq!(editor(&rt).input.text, "Grace");
        assert_eq!(
            rt.state.preview_ui.table_rev, revision,
            "typing must reuse the grid"
        );
        assert!(rt.state.sheet_has_edits());
        assert!(!rt.state.can_leave_sheet());
        key(&mut rt, Key::Left, false);
        assert_eq!(editor(&rt).address, "A2");
        assert_eq!(editor(&rt).input.focus, 4);
        key(&mut rt, Key::Escape, false);
        assert_eq!(editor(&rt).input.text, "Ada");
        assert!(rt.state.can_leave_sheet());
        key(&mut rt, Key::Text("新".into()), false);
        assert_eq!(editor(&rt).input.text, "新");
        key(&mut rt, Key::Escape, false);
        key(&mut rt, Key::Escape, false);
        assert!(rt.state.preview_ui.sheet_editor.is_none());
    }

    #[test]
    fn keyboard_walks_rows_and_ranges_without_taking_text_navigation() {
        let mut rt = runtime(sample(), 620.);
        click(&mut rt, "name");
        key(&mut rt, Key::Tab, false);
        assert_eq!(editor(&rt).address, "B1");
        key(&mut rt, Key::Tab, false);
        assert_eq!(editor(&rt).address, "A2");
        key(&mut rt, Key::Tab, true);
        assert_eq!(editor(&rt).address, "B1");
        key(&mut rt, Key::Enter, false);
        assert_eq!(editor(&rt).address, "B2");
        key(&mut rt, Key::Enter, true);
        assert_eq!(editor(&rt).address, "B1");
        key(&mut rt, Key::Left, true);
        assert_eq!(editor(&rt).address, "A1:B1");
        key(&mut rt, Key::Down, true);
        assert_eq!(editor(&rt).address, "A1:B2");
        assert_eq!(
            editor(&rt).copy_text(active_sheet_on_app(&rt.state).unwrap()),
            "name\ttotal\nAda\t12"
        );
        key(&mut rt, Key::Right, false);
        assert_eq!(editor(&rt).address, "B2");
        key(&mut rt, Key::Function(2), false);
        key(&mut rt, Key::Left, false);
        assert_eq!(editor(&rt).input.focus, 1);
        assert_eq!(editor(&rt).address, "B2");
    }

    #[test]
    fn arrows_and_tab_reveal_virtual_cells_clear_of_the_frozen_index() {
        let mut state = sample();
        let csv = (0..16)
            .map(|c| format!("Column-{c}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut data = decode_spreadsheet_preview(
            Path::new("totals.csv"),
            format!("{csv}\n{csv}").as_bytes(),
            false,
        )
        .unwrap();
        data.file_version = Some(json!({"fingerprint":"wide"}));
        state.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
        state.sync_preview_ui();
        let mut rt = runtime(state, 330.);
        click(&mut rt, "Column-0");
        let [left, _, width, _] = rt.presented("spreadsheet-table-scroll-0").unwrap().0;
        let visible = |rt: &rune::Runtime<AppState>| {
            let [x, _, w, _] = rt.presented("sheet-active-cell").unwrap().0;
            assert!(x >= left + super::super::ROW_INDEX_WIDTH && x + w <= left + width);
        };
        for _ in 0..15 {
            key(&mut rt, Key::Right, false);
            visible(&rt);
        }
        assert_eq!(editor(&rt).address, "P1");
        // Tab jumps across the entire worksheet. Rune mounts the new window
        // of columns on the next layout pass after measuring the scroll.
        key(&mut rt, Key::Tab, false);
        rt.frame(0.016);
        assert_eq!(editor(&rt).address, "A2");
        visible(&rt);
        key(&mut rt, Key::Tab, true);
        rt.frame(0.016);
        assert_eq!(editor(&rt).address, "P1");
        visible(&rt);
        for _ in 0..4 {
            key(&mut rt, Key::Left, false);
            visible(&rt);
        }
    }

    #[test]
    fn save_advances_only_after_the_preview_is_fresh_and_retries_in_place() {
        let mut rt = runtime(sample(), 620.);
        click(&mut rt, "name");
        key(&mut rt, Key::Text("Person".into()), false);
        key(&mut rt, Key::Enter, false);
        let id = editor(&rt).pending.unwrap();
        assert!(!rt.state.can_leave_sheet());
        assert_eq!(editor(&rt).address, "A1");
        rt.update(move |s, _| {
            s.handle_spreadsheet_response("ws", id, PATCH, Err("Could not save"));
        });
        rt.frame(0.);
        assert_eq!(editor(&rt).input.text, "Person");
        assert_eq!(editor(&rt).address, "A1");
        assert!(editor(&rt).input.focused);
        key(&mut rt, Key::Tab, false);
        let id = editor(&rt).pending.unwrap();
        rt.update(move |s, _| {
            s.handle_spreadsheet_response("ws", id, PATCH, Ok(&json!({"ok":true})));
        });
        rt.frame(0.);
        assert!(editor(&rt).refreshing);
        rt.update(|s, _| {
            s.active_file_preview_request_id = None;
            let data = s
                .active_file_preview
                .as_mut()
                .unwrap()
                .spreadsheet
                .as_mut()
                .unwrap();
            data.sheets[0].rows[0][0] = "Person".into();
            data.file_version = Some(json!({"fingerprint":"fresh"}));
            s.sync_preview_ui();
        });
        rt.frame(0.);
        assert_eq!(editor(&rt).address, "B1");
        assert_eq!(editor(&rt).input.selected(), "total");
        assert!(editor(&rt).input.focused);
        key(&mut rt, Key::Text("Cost".into()), false);
        assert_eq!(
            editor(&rt).patch("/ws").unwrap()["expectedFileVersion"]["fingerprint"],
            "fresh"
        );
        key(&mut rt, Key::Command('s'), false);
        assert_eq!(editor(&rt).after_save, Some((0, 1)));
        assert!(editor(&rt).pending.is_some());
    }

    #[test]
    fn read_only_selection_supports_copy_and_range_navigation_without_editing() {
        let mut state = sample();
        state
            .active_file_preview
            .as_mut()
            .unwrap()
            .spreadsheet
            .as_mut()
            .unwrap()
            .format = "XLS".into();
        let mut rt = runtime(state, 620.);
        click(&mut rt, "Ada");
        assert!(!editor(&rt).editable());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("spreadsheet-value"))
        );
        key(&mut rt, Key::Right, true);
        assert_eq!(editor(&rt).address, "A2:B2");
        assert_eq!(
            editor(&rt).copy_text(active_sheet_on_app(&rt.state).unwrap()),
            "Ada\t12"
        );
        key(&mut rt, Key::Command('s'), false);
        assert!(editor(&rt).pending.is_none());
        assert!(!rt.state.sheet_has_edits());
    }

    #[test]
    fn clicking_a_virtualized_cell_opens_the_editor() {
        let mut rt = runtime(sample(), 620.);
        click(&mut rt, "Ada");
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
