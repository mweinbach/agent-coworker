//! Native file/folder/save dialog options and platform-consistent confirmation prompt
//! builders matching `apps/desktop/electron/services/dialogs.ts` and `ipc/files.ts`.

use std::path::{Path, PathBuf};

use cowork_config::host_platform;
use rune::FileDialogOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmDialogKind {
    Info,
    Warning,
    Question,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmDialogSpec {
    pub kind: ConfirmDialogKind,
    pub title: String,
    pub message: String,
    pub detail: Option<String>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub buttons: Vec<String>,
    pub default_button_index: usize,
    pub cancel_button_index: usize,
    pub confirm_button_index: usize,
}

pub fn build_open_folder_dialog(title: Option<&str>) -> FileDialogOptions {
    FileDialogOptions {
        title: title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Select a Workspace Folder")
            .to_string(),
        ..Default::default()
    }
}

pub fn build_open_files_dialog(title: Option<&str>, allow_multiple: bool) -> FileDialogOptions {
    // Single vs. multi-select is chosen by `Tx::open_file` vs. `Tx::open_files`.
    let _ = allow_multiple;
    FileDialogOptions {
        title: title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Select Files")
            .to_string(),
        ..Default::default()
    }
}

/// Convert an explicit native selection to workspace-relative text references. Resolve
/// symlinks for confinement, but never open, copy or authorize an upload of a selected file.
pub(crate) fn workspace_file_references(
    root: &Path,
    picked: Vec<PathBuf>,
) -> Result<Vec<String>, &'static str> {
    let root = root
        .canonicalize()
        .map_err(|_| "The workspace folder is unavailable.")?;
    let mut files = Vec::with_capacity(picked.len());
    for path in picked {
        let target = path
            .canonicalize()
            .map_err(|_| "A selected file is unavailable.")?;
        let relative = target
            .strip_prefix(&root)
            .ok()
            .filter(|rel| !rel.as_os_str().is_empty())
            .ok_or("Choose files inside the current workspace folder.")?;
        let mut reference = String::new();
        for part in relative.iter() {
            if !reference.is_empty() {
                reference.push('/');
            }
            reference.push_str(
                part.to_str()
                    .ok_or("A filename cannot be represented in chat text.")?,
            );
        }
        files.push(reference);
    }
    files.sort_unstable();
    files.dedup();
    Ok(files)
}

pub fn build_save_canvas_dialog(source_path: &Path) -> FileDialogOptions {
    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let suggested = format!("{stem} copy{ext}");

    FileDialogOptions {
        title: "Save Canvas document as".to_string(),
        directory: source_path.parent().map(Path::to_path_buf),
        file_name: Some(suggested),
        ..Default::default()
    }
}

pub fn build_confirm_dialog(
    kind: ConfirmDialogKind,
    title: impl Into<String>,
    message: impl Into<String>,
    detail: Option<String>,
    confirm_label: Option<&str>,
    cancel_label: Option<&str>,
    default_confirm: bool,
) -> ConfirmDialogSpec {
    build_confirm_dialog_for_platform(
        kind,
        title,
        message,
        detail,
        confirm_label,
        cancel_label,
        default_confirm,
        host_platform(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_confirm_dialog_for_platform(
    kind: ConfirmDialogKind,
    title: impl Into<String>,
    message: impl Into<String>,
    detail: Option<String>,
    confirm_label: Option<&str>,
    cancel_label: Option<&str>,
    default_confirm: bool,
    platform: &str,
) -> ConfirmDialogSpec {
    let confirm = confirm_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Confirm")
        .to_string();
    let cancel = cancel_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancel")
        .to_string();

    if platform == "darwin" {
        let default_button_index = usize::from(default_confirm);
        ConfirmDialogSpec {
            kind,
            title: title.into(),
            message: message.into(),
            detail,
            buttons: vec![cancel.clone(), confirm.clone()],
            confirm_label: confirm,
            cancel_label: cancel,
            default_button_index,
            cancel_button_index: 0,
            confirm_button_index: 1,
        }
    } else {
        let default_button_index = usize::from(!default_confirm);
        ConfirmDialogSpec {
            kind,
            title: title.into(),
            message: message.into(),
            detail,
            buttons: vec![confirm.clone(), cancel.clone()],
            confirm_label: confirm,
            cancel_label: cancel,
            default_button_index,
            cancel_button_index: 1,
            confirm_button_index: 0,
        }
    }
}

pub fn build_launchable_file_confirm(file_path: &Path) -> ConfirmDialogSpec {
    let name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    build_confirm_dialog(
        ConfirmDialogKind::Warning,
        "Open file that can run code?",
        format!("“{name}” can run programs on this computer."),
        Some(
            "Opening it runs it outside Cowork’s sandbox. Only continue if you trust where this file came from."
                .to_string(),
        ),
        Some("Open Anyway"),
        Some("Cancel"),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_references_reject_a_mixed_selection_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("meeting notes.md");
        let outside = dir.path().join("private.md");
        std::fs::write(&inside, []).unwrap();
        std::fs::write(&outside, []).unwrap();
        assert!(workspace_file_references(&root, vec![inside.clone(), outside.clone()]).is_err());
        assert_eq!(
            workspace_file_references(&root, vec![inside]).unwrap(),
            ["meeting notes.md"]
        );
        #[cfg(unix)]
        {
            let link = root.join("linked notes.md");
            std::os::unix::fs::symlink(outside, &link).unwrap();
            assert!(workspace_file_references(&root, vec![link]).is_err());
        }
    }

    #[test]
    fn button_order_matches_platform_conventions() {
        let mac = build_confirm_dialog_for_platform(
            ConfirmDialogKind::Warning,
            "Title",
            "Message",
            None,
            Some("Delete"),
            Some("Keep"),
            false,
            "darwin",
        );
        assert_eq!(mac.buttons, vec!["Keep", "Delete"]);
        assert_eq!(mac.cancel_button_index, 0);
        assert_eq!(mac.confirm_button_index, 1);
        assert_eq!(mac.default_button_index, 0);

        let win = build_confirm_dialog_for_platform(
            ConfirmDialogKind::Warning,
            "Title",
            "Message",
            None,
            Some("Delete"),
            Some("Keep"),
            false,
            "win32",
        );
        assert_eq!(win.buttons, vec!["Delete", "Keep"]);
        assert_eq!(win.confirm_button_index, 0);
        assert_eq!(win.cancel_button_index, 1);
        assert_eq!(win.default_button_index, 1);
    }
}
