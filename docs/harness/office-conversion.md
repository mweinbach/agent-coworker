# Document previews and Office rendering

Open a file from the workspace explorer or a link in chat. Cowork can display a preview beside the conversation or use the available window when space is tight. Large files may show only a bounded preview. Check the notice in the viewer before relying on the displayed content.

| Format | What you can do | Fidelity and requirements |
| --- | --- | --- |
| PDF | Change pages and zoom in the native viewer. | The Rust Hayro renderer reads the opened file snapshot and renders one page at a time. |
| Word (`.docx`) | Read headings, paragraphs, simple lists, tables, and embedded raster images. | Cowork extracts a read-only document view locally. Page breaks, fonts, and exact Word layout can differ. Open the source in Word to check print layout. |
| CSV and Excel (`.xlsx`) | Select cells, send a range to chat, or edit a single cell. | Saving goes through the workspace server, which checks the version of the file. |
| Other workbooks (`.xls`, `.xlsm`, `.xlsb`, `.ods`) | Browse the available sheets and cells. | These previews are read-only. |
| PowerPoint (`.pptx`, `.ppt`) | Browse slide thumbnails, step through the deck, or use the grid. | The workspace server uses managed LibreOffice and Poppler. When rendering is unavailable, `.pptx` can fall back to text-only SVG slides. This fallback omits images and layout. |
| Markdown and source files | Read rendered Markdown or highlighted source. | Turn on **Canvas** in **Settings → Desktop → Optional features** to edit supported files beside chat. |

## Work with a spreadsheet

Click a cell and Shift-click a second cell to extend the selection. You can also choose **Range** and click the opposite corner. **Ask agent** adds the sheet name, cell addresses, and values to your chat draft. Review the draft before sending. Large selections include a notice when the values are cut short.

To change a value directly, select one cell, edit its contents, and choose **Save**. If another application changed the workbook, reload the file and review the latest values before trying again.

## Troubleshoot slide rendering

If your slides are JavaScript modules, edit the source in Canvas and export a PowerPoint deck from your slide project. Open the exported deck in the explorer to view it. Opening a source file never runs the module.

A text-only slide can still help you inspect the words. Use the original presentation to check graphics and placement. The server handles `cowork/workspace/presentation/preview` with its managed Office runtime. The LibreOffice runtime diagnostic checks availability in the selected workspace. PDF and Word previews run locally in the desktop viewer and do not require Office conversion.

## Implementation

- [Authorized workspace reads](../../crates/cowork-desktop/src/native/file_preview_read.rs) check and cap file reads.
- [Native preview components](../../crates/cowork-desktop/src/views/preview/) render documents, spreadsheets, and presentations.
- [Workspace RPC handlers](../../crates/cowork-server/src/office_backups_imports_routes.rs) handle document saves, spreadsheet patches, and presentation rendering.
- The [task artifact service](../../crates/cowork-harness/src/tasks/preview_diff.rs) separately previews and compares saved artifact versions.
