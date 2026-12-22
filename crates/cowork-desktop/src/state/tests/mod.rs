use super::TurnAttachmentInputPart;

mod part_01;
mod part_02;
mod part_03;
mod part_04;
mod part_05;
mod part_06;
mod part_07;
mod part_08;
mod part_09;
mod part_10;
mod part_11;

fn uploaded(name: &str) -> TurnAttachmentInputPart {
    TurnAttachmentInputPart::UploadedFile {
        filename: name.to_string(),
        path: format!("/tmp/repo/uploads/{name}"),
        mime_type: "text/markdown".to_string(),
    }
}
