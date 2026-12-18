//! Native workspace file preview decoders and renderers.

pub mod decoder;
pub mod documents;
pub(crate) mod office;
pub mod pdf;
pub(crate) mod pdf_gpu;
pub(crate) mod pdf_ocr;
pub mod presentation;
pub mod spreadsheet;
pub mod state;
pub(crate) mod word;

#[cfg(test)]
mod tests;

pub use decoder::{decode_spreadsheet_preview, excel_column_name};
pub use presentation::render_presentation_preview;
pub use spreadsheet::render_spreadsheet_preview;
pub use state::{
    MAX_PREVIEW_CELLS, MAX_PREVIEW_COLS, MAX_PREVIEW_ROWS, MAX_SHEET_TABS, PresentationLayoutMode,
    PresentationPreviewData, PresentationSlideData, PreviewUiState, SpreadsheetCellAlign,
    SpreadsheetPreviewData, SpreadsheetSheetData,
};
