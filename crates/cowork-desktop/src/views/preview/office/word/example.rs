//! The sample document of the Word scenes.

use cowork_office::docs::create::{NewDocument, create};
use cowork_office::docs::edit::EditOptions;
use cowork_office::docs::session::Session;

use rune::TextEdit;

use super::{Find, Menu, Word, WordPreview};
use crate::state::{AppState, FilePreviewState, PreviewImage};
use crate::views::preview::office::OfficeEditor;

fn document() -> Result<Session, String> {
    let markdown = include_str!("../../../../../examples/vendor-review/Report.md");
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        ..Default::default()
    };
    let bytes = create(&spec, EditOptions::default())?.bytes;
    let mut doc = Session::open(&bytes, "Dana Reyes")?;
    doc.set_date("2026-03-02T09:30:00Z".into());
    let pick = |doc: &mut Session, words: &str| {
        if let Some(found) = doc.matches(words).first() {
            doc.select(found);
        }
    };
    pick(&mut doc, "$700 more");
    doc.comment("Is that before tax?")?;
    let id = doc
        .comments()
        .first()
        .map(|c| c.id.clone())
        .unwrap_or_default();
    doc.reply(&id, "Both fees are before tax.")?;
    doc.set_tracking(true)?;
    pick(&mut doc, "costs extra");
    doc.insert("has no price yet")?;
    doc.set_tracking(false)?;
    pick(&mut doc, "Choose Finch Films");
    Ok(doc)
}

/// Opens the sample next to the chat, to read or to edit.
pub(crate) fn show(state: &mut AppState, edit: bool) -> Result<(), String> {
    let doc = document()?;
    let bytes = cowork_office::docs::session::save(doc.snapshot())?;
    let workspace = state.active_workspace().ok_or("no workspace")?;
    let path = format!("{}/Report.docx", workspace.path.trim_end_matches('/'));
    let workspace_id = workspace.id.clone();
    state.active_file_preview = Some(FilePreviewState {
        workspace_id: workspace_id.clone(),
        path: path.clone(),
        title: "Report.docx".into(),
        is_binary: true,
        image: Some(PreviewImage::Word(WordPreview::open(&bytes)?)),
        ..Default::default()
    });
    state.sync_preview_ui();
    if edit {
        let mut word = Word::editor(doc);
        let popup = std::env::var("COWORK_SCENE_POPUP");
        if popup.as_deref() == Ok("find") {
            word.find = Some(Find {
                query: TextEdit::new("Finch"),
                ..Default::default()
            });
            word.search();
        }
        word.menu = match popup.as_deref() {
            Ok("style") => Some(Menu::Style),
            Ok("color") => Some(Menu::Color),
            Ok("table") => Some(Menu::NewTable),
            Ok("insert") => Some(Menu::Insert),
            Ok("context") => Some(Menu::Context([900., 420.])),
            _ => None,
        };
        state.preview_ui.office = Some(Box::new(OfficeEditor {
            workspace: workspace_id,
            path,
            word: Some(word),
            ..Default::default()
        }));
    }
    Ok(())
}
