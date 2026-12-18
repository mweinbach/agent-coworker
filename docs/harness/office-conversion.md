# Editing documents and previewing files

Open a file from the workspace explorer or a link in chat. Cowork can display a preview beside the conversation or use the available window when space is tight. Large files may show only a bounded preview. Check the notice in the viewer before relying on the displayed content.

| Format                                             | What you can do                                                                                                                                 | Fidelity and requirements                                                                                                                                                       |
| -------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PDF                                                | Change pages, zoom, select and copy text, search (`Cmd/Ctrl+F`), and follow links in the native viewer.                                         | Darkline's `reader-core` engine reads the opened file snapshot and renders pages progressively with cached 512 px tiles and system font fallback.                               |
| Word (`.docx`)                                     | Read the document with embedded pictures. Edit paragraphs, headings, and table cells.                                                           | The editor lays out text to fit your window. Check the printed layout and pagination in Word.                                                                                   |
| CSV and Excel (`.xlsx`)                            | Select cells, send a range to chat, or edit a single cell.                                                                                      | Saving goes through the workspace server, which checks the version of the file.                                                                                                 |
| Other workbooks (`.xls`, `.xlsm`, `.xlsb`, `.ods`) | Browse the available sheets and cells.                                                                                                          | These previews are read-only.                                                                                                                                                   |
| PowerPoint (`.pptx`, `.ppt`)                       | Browse slides in the grid or filmstrip. In .pptx files, edit slide text and existing notes, or change slide order. Legacy .ppt is preview-only. | The workspace server uses managed LibreOffice and Poppler. When rendering is unavailable, `.pptx` can fall back to text-only SVG slides. This fallback omits images and layout. |
| Markdown and source files                          | Switch between editing and previewing supported text files.                                                                                     | Choose **Edit** in the preview. Turn on **Canvas** in **Settings → Desktop → Optional features** to open supported files in Canvas automatically.                               |

## Edit a Word document or PowerPoint deck

Open the file and choose **Edit**. Changes stay in the editor until you save them. Use **Save** or Cmd/Ctrl+S, then **Done** to return to the preview. **Save As** creates a new file with the same extension in this workspace. Choose a name that is not already in use. If the original changed on disk, the server blocks the save and keeps your draft open so you can review or copy your edits before reloading.

- In Word, click in a paragraph or table cell and type. Press Enter to add a paragraph. Select text and use Cmd/Ctrl+B, I, or U to toggle bold, italic, or underline. Choose **Body**, **Title**, **H1**, or **H2** for the paragraph style. Undo and redo apply to the current text field.
- In PowerPoint, use the filmstrip or Page Up and Page Down to change slides. Click a text area to focus its field below the preview. Use the up and down controls to move the slide. A rendered slide shows the saved version until the next save. When the managed renderer is unavailable, you can still edit the text.
- Cowork preserves the other contents of the Office package, including embedded pictures. Use the original Office application for moving graphics, adjusting page layout, or editing protected controls, dynamic fields, and tracked changes.

## Edit Markdown and code

Choose **Edit** to work on the source and **Preview** to check the result. Use Cmd/Ctrl+B, I, or K for bold, italic, or a Markdown link. Enter continues lists and task checkboxes. Press Enter on an empty list item to end the list. In code, Enter follows the current indentation. Large files use simpler highlighting and wrapping to keep typing responsive.

## Work with a spreadsheet

Click a cell and Shift-click a second cell to extend the selection. You can also choose **Range** and click the opposite corner. **Ask agent** adds the sheet name, cell addresses, and values to your chat draft. Review the draft before sending. Large selections include a notice when the values are cut short.

Select a cell and start typing to replace its value, or press F2 to edit it. Enter saves and moves down. Tab saves and moves right. Hold Shift to reverse direction, or press Escape to cancel. Use **Save** or Cmd/Ctrl+S to save in place. Copy a range with Cmd/Ctrl+C to put tab-separated data on the clipboard. Paste into one cell at a time. If another application changed the workbook, reload the file and review the latest values before trying again.

## Troubleshoot slide rendering

If your slides are JavaScript modules, edit the source in Canvas and export a PowerPoint deck from your slide project. Open the exported deck in the explorer to view it. Opening a source file never runs the module.

A text-only slide can still help you inspect the words. Use the original presentation to check graphics and placement. The server handles `cowork/workspace/presentation/preview` with its managed Office runtime. The LibreOffice runtime diagnostic checks availability in the selected workspace. PDF and Word previews run locally in the desktop viewer and do not require Office conversion.

## Implementation

- [Authorized workspace reads](../../crates/cowork-desktop/src/native/file_preview_read.rs) check and cap file reads.
- [Native preview components](../../crates/cowork-desktop/src/views/preview/) render documents, spreadsheets, and presentations.
- [Workspace RPC handlers](../../crates/cowork-server/src/office_backups_imports_routes.rs) handle document saves, spreadsheet patches, and presentation rendering.
- The [task artifact service](../../crates/cowork-harness/src/tasks/preview_diff.rs) separately previews and compares saved artifact versions.
