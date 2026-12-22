//! Native workspace file preview decoders and renderers.

pub mod documents;
pub(crate) mod office;
pub mod pdf;
pub(crate) mod pdf_ocr;
pub mod presentation;
pub mod sheet;
pub mod state;
pub(crate) mod word;

#[cfg(test)]
mod tests;

pub use presentation::render_presentation_preview;
pub use sheet::{SpreadsheetPreviewData, read_spreadsheet, render_spreadsheet_preview};
pub use state::{
    PresentationLayoutMode, PresentationPreviewData, PresentationSlideData, PreviewUiState,
};
