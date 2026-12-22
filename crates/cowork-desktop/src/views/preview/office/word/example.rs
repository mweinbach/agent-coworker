//! The sample document of the Word scenes.

use cowork_office::docs::create::{NewDocument, create};
use cowork_office::docs::edit::EditOptions;
use cowork_office::docs::session::{Motion, Session, Side};

use rune::TextEdit;

use super::{Find, Menu, Word, WordPreview};
use crate::state::{AppState, FilePreviewState, PreviewImage};
use crate::views::preview::office::OfficeEditor;

/// What a browser puts on the clipboard.
const WEB_PAGE: &str = r##"<h1 style="font-family:Arial">Studio visit</h1>
<p style="font-family:Georgia;font-size:14px;color:#444">Finch Films showed us <b>two rooms</b>, with
<a href="https://example.com/rooms">photos online</a> and <span style="background:#ffff00">a quote for March</span>.</p>
<ol><li>Room A<ul><li>Daylight</li><li>Seats four</li></ul></li><li>Room B</li></ol>
<table border="1"><tr><th>Room</th><th>Day rate</th><th>Notes</th></tr>
<tr><td>A</td><td style="text-align:right">$900</td><td rowspan="2" style="vertical-align:middle;background:#eef4fa">Both need a deposit</td></tr>
<tr><td>B</td><td style="text-align:right">$650</td></tr></table>
<blockquote>We can hold either room for a week.</blockquote>
<pre>room = "A"
hold(room, days=7)</pre>"##;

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
        let popup = std::env::var("COWORK_SCENE_POPUP");
        let mut doc = doc;
        if popup.as_deref() == Ok("paste") {
            doc.go(Motion::Document(Side::Back), false);
            doc.enter()?;
            doc.go(Motion::Document(Side::Back), false);
            doc.paste_rich(&cowork_office::html::read(WEB_PAGE))?;
        }
        let mut word = Word::editor(doc);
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
