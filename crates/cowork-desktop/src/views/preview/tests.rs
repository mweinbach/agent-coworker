//! Shared preview test helpers imported by sibling `#[cfg(test)]` modules
//! (`documents`, `office::slides`, `sheet`).
//!
//! The preview test suite itself lives in `tests/integration/preview_tests.rs`.

use rune::render::write_png;
use rune::{Cx, El, el, row};

use super::render_spreadsheet_preview;
use crate::actions::{Action, NativeAction, NavAction, ShellAction, StoreEvent};
use crate::state::{AppState, FilePreviewState, WorkspaceRecord};
use crate::theme;
use crate::views::shell::side_tabs::{SideTab, open_file_tab};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Builds a valid uncompressed (STORE) ZIP archive in memory for testing `.xlsx` parsing.
pub(super) fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for &(name, data) in entries {
        let local_offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let size = data.len() as u32;
        let sum = crc32(data);

        // Local file header
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // compression: STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&sum.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory file header
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // flags
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // STORE
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&sum.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&name_len.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central_dir);

    // End of central directory
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

pub(super) fn render_preview_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = state.effective_dark(cx.system_dark());
    let (kit, tokens) = theme::build_kit(dark, false, false);
    cx.foreground(tokens.text_base);
    cx.focus_ring(2.0, 2.5, tokens.focus_ring);
    el().w_full().h_full().fill(tokens.panel_bg).child(
        row()
            .w_full()
            .h_full()
            .child(render_spreadsheet_preview(state, &kit, &tokens)),
    )
}

pub(super) fn encode_png_slide_data_url(width: u32, height: u32, top_rgb: [u8; 3]) -> String {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            if y < 14 {
                rgba.extend_from_slice(&[top_rgb[0], top_rgb[1], top_rgb[2], 255]);
            } else if x > 28 && x < width - 28 && y > 36 && y < height - 24 {
                rgba.extend_from_slice(&[244, 244, 248, 255]);
            } else {
                rgba.extend_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    let dir = tempfile::tempdir().expect("tempdir for test png");
    let file = dir.path().join("slide.png");
    write_png(&file, width, height, &rgba).expect("write slide png");
    let png_bytes = std::fs::read(&file).expect("read slide png");
    format!(
        "data:image/png;base64,{}",
        data_encoding::BASE64.encode(&png_bytes)
    )
}

/// Tries every way to take the open file out of the preview pane while its editor has changes that
/// are not saved. `holds` tells whether they are still there.
pub(super) fn try_every_way_out(s: &mut AppState, holds: impl Fn(&AppState) -> bool) {
    let open = s.active_file_preview.clone().unwrap();
    let home = open.workspace_id.clone();
    let text = |workspace: &str, name: &str| FilePreviewState {
        workspace_id: workspace.into(),
        path: format!("/files/{name}"),
        title: name.into(),
        content: Some("words".into()),
        ..Default::default()
    };
    let tab_of = |p: &FilePreviewState| SideTab::File {
        path: p.path.clone(),
        title: p.title.clone(),
    };
    let readme = text(&home, "readme.txt");
    let has_tab = open.spreadsheet.is_none() && open.presentation.is_none();
    for preview in [Some(&readme), has_tab.then_some(&open)]
        .into_iter()
        .flatten()
    {
        let key = (preview.workspace_id.clone(), preview.path.clone());
        s.shell_ui.open_file_previews.insert(key, preview.clone());
        open_file_tab(s, preview.path.clone(), preview.title.clone());
    }
    s.workspaces
        .push(WorkspaceRecord::new("other", "Other", "/other", 2));
    let assert_held = |s: &AppState, what: &str| {
        let now = s.active_file_preview.as_ref().map(|p| p.path.clone());
        assert_eq!(now.as_ref(), Some(&open.path), "{what}");
        assert!(holds(s), "{what}");
    };

    let shell = |action| Action::Shell(action);
    let load = NativeAction::LoadFilePreview {
        workspace_id: home.clone(),
        path: "/files/readme.txt".into(),
    };
    for (what, action) in [
        ("close", shell(ShellAction::CloseFilePreview)),
        (
            "choose a tab",
            shell(ShellAction::SelectSideTab(tab_of(&readme))),
        ),
        (
            "open",
            shell(ShellAction::OpenFilePreview(Box::new(readme.clone()))),
        ),
        ("load", Action::Native(load)),
        (
            "remove the workspace",
            Action::Native(NativeAction::RemoveWorkspace(home.clone())),
        ),
    ] {
        s.dispatch(action);
        assert_held(s, what);
    }
    if has_tab {
        // The question is behind this tab, so it comes to the front.
        s.dispatch(shell(ShellAction::SelectSideTab(SideTab::Files)));
        assert_held(s, "show the files");
        s.dispatch(shell(ShellAction::CloseSideTab(tab_of(&open))));
        assert_held(s, "close the tab");
        assert_eq!(s.shell_ui.active_side_tab, Some(tab_of(&open)));
    }

    // Closing another tab can move on to a file.
    s.dispatch(shell(ShellAction::SelectSideTab(SideTab::Files)));
    s.dispatch(shell(ShellAction::CloseSideTab(SideTab::Files)));
    assert_held(s, "close another tab");

    // Another file can finish loading after more was typed.
    s.active_file_preview_request_id = Some("late".into());
    s.apply_store_event(StoreEvent::FilePreviewLoaded {
        request_id: "late".into(),
        workspace_id: home.clone(),
        path: readme.path.clone(),
        result: Ok(readme.clone()),
    });
    assert_held(s, "another file loads");

    s.dispatch(Action::Navigate(NavAction::OpenNewChat {
        workspace_id: Some(home.clone()),
    }));
    assert_held(s, "another chat");
    s.dispatch(Action::Navigate(NavAction::SelectWorkspace("other".into())));
    s.active_workspace_id = Some("other".into());
    assert_held(s, "another workspace");
    s.toasts.clear();
    s.dispatch(shell(ShellAction::OpenFilePreview(Box::new(text(
        "other", "b.txt",
    )))));
    assert_held(s, "open a file of another workspace");
    // The tab with the question is not shown here.
    assert_eq!(s.toasts.iter().any(|t| t.key == "unsaved-file"), has_tab);
    s.active_workspace_id = Some(home.clone());

    let renamed = open.path.replace('.', "-2.");
    s.apply_store_event(StoreEvent::WorkspaceEntryRenamed {
        workspace_id: home,
        old_path: open.path.clone(),
        new_path: renamed.clone(),
    });
    let now = s.active_file_preview.as_ref().map(|p| p.path.clone());
    assert_eq!(now, Some(renamed.clone()), "rename");
    assert!(holds(s), "rename");
    if has_tab {
        let has = |path: &str| {
            let mut tabs = s.shell_ui.side_tabs.iter();
            tabs.any(|t| matches!(t, SideTab::File { path: p, .. } if p == path))
        };
        assert!(has(&renamed) && !has(&open.path));
    }
}
