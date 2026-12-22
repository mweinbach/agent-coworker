# Office and PDF files

People open and edit these files in the desktop viewer. Agents work on the same files with built-in tools and skills. Both use code that ships with Cowork, so a file can be read, drawn, changed, or exported without Microsoft Office, LibreOffice, Python, or Node.

## In the desktop app

Open a file from the workspace explorer or a link in chat. Cowork can display a preview beside the conversation or use the available window when space is tight. Large files may show only a bounded preview. Check the notice in the viewer before relying on the displayed content.

| Format                                             | What you can do                                                                                                                                                                                                                | Fidelity and requirements                                                                                                                                                                                                                                                                                                                                                                                                                             |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PDF                                                | Change pages, zoom, select and copy text, search (`Cmd/Ctrl+F`), follow links, run OCR on scans, highlight/underline/strike through text, add or edit sticky notes, rotate or delete pages, and undo/redo/save (`Cmd/Ctrl+S`). | Darkline's `reader-core`, `reader-ocr`, and `reader-ops` read the opened snapshot, render progressively with 512 px CPU tiles, recognize scanned text with Apple Vision / Windows OCR / PP-OCR, and save standard PDF annotations atomically. Saved annotations and edits are also visible and editable by the agent via `pdf_*` tools (`reader-mcp`). |
| Word (`.docx`, `.docm`) | Read real pages with headers, footers, pictures, tables, footnotes, and comments. Zoom, select and copy text, search, and follow links. Edit in the page. | Cowork lays out the pages itself. Line and page breaks can differ from Word when a font is missing or a feature is not drawn. `.doc`, `.odt`, and `.rtf` files show their text only. |
| CSV and Excel (`.xlsx`)                            | Select cells, send a range to chat, or edit a single cell.                                                                                                                                                                     | Saving goes through the workspace server, which checks the version of the file.                                                                                                                                                                                                                                                                                                                                                                       |
| Other Excel and OpenDocument spreadsheets (`.xlsm`, `.xlam`, `.xlsb`, `.xls`, `.xla`, `.ods`) | Browse the sheets and cells, copy a range, or send it to chat. | These previews are read-only. Password-protected workbooks open in the default app. |
| PowerPoint (`.pptx`, `.pptm`, `.ppsx`, `.potx`, `.ppt`) | Browse slides in the grid or filmstrip. Edit slides, shapes, text, tables, and notes, and present full screen. Legacy .ppt is preview-only. | Slides are drawn by Cowork with their theme, layouts, shapes, tables, and charts. No Office application is needed. |
| Markdown and source files                          | Switch between editing and previewing supported text files.                                                                                                                                                                    | Choose **Edit** in the preview. Turn on **Canvas** in **Settings → Desktop → Optional features** to open supported files in Canvas automatically.                                                                                                                                                                                                                                                                                                     |

### Edit a Word document or PowerPoint deck

Open the file and choose **Edit**. Changes stay in the editor until you save them. Use **Save** or Cmd/Ctrl+S, then **Done** to return to the preview. In Word, you can go on typing during a save. **Save As** creates a new file with the same extension in this workspace. Choose a name that is not already in use. If the original changed on disk, the server blocks the save and keeps your draft open so you can review or copy your edits before reloading.

- In Word, click in the page and type. The toolbar sets the paragraph style, font, size, bold, italic, underline, strikethrough, colors, lists, alignment, and indents. **Insert** adds a table, a picture, a link, a comment, or a page break. When the caret is in a table, **Table** adds and deletes rows and columns, and Tab goes to the next cell. Undo and redo cover the whole document. Cmd/Ctrl+F opens find and replace.
- In Word, **Review** turns on change tracking, shows or hides tracked changes, and accepts or rejects all of them. Comments and tracked changes carry the name of the account that is signed in to the computer. Comments are listed beside the pages, or below them in a narrow window. Text copied in the same document keeps its look when it is pasted. Cmd/Ctrl+Shift+V pastes it plain, and text from other apps always takes on the look of the text around it.
- In PowerPoint, click a shape on the slide to select it. Drag to move it, use the handles to resize or turn it, and use the arrow keys to nudge it. Shift-click selects several shapes. A second click on a group selects the shape inside it. Guides show when a shape lines up with the slide or with another shape.
- Double-click a shape, a text box, or a table cell to type in it. Tab goes to the next cell, or changes the level of a list item. Escape returns to the shape. While you type, the text has one size and simple line spacing. The slide shows the exact look when you finish.
- The toolbar has slides and layouts, text boxes, shapes, lines, pictures, tables, charts, fonts, colors, alignment, and the order of shapes. Right-click a slide in the list to duplicate, hide, move, or delete it. Alt with the up or down arrow also moves a slide.
- Type speaker notes below the slide. The play button starts the slide show from the current slide, and Escape ends it. Undo and redo cover the whole presentation and keep working after a save.
- Chart data, theme colors and fonts, transitions, crops, and alternative text are changed through the agent. Animations and media stay in the file but do not play.
- Files over 28 MB can be viewed but not edited.
- Cowork keeps the other contents of the Office file as they were, including parts that it does not draw. An edit that it cannot make is refused with a reason. In Word documents, use the original application to move graphics or to change text boxes, protected controls, and dynamic fields.

### Edit Markdown and code

Choose **Edit** to work on the source and **Preview** to check the result. Use Cmd/Ctrl+B, I, or K for bold, italic, or a Markdown link. Enter continues lists and task checkboxes. Press Enter on an empty list item to end the list. In code, Enter follows the current indentation. Large files use simpler highlighting and wrapping to keep typing responsive.

### Work with a spreadsheet

Click a cell and Shift-click a second cell to extend the selection. You can also choose **Range** and click the opposite corner. **Ask agent** adds the sheet name, cell addresses, and values to your chat draft. Review the draft before sending. Large selections include a notice when the values are cut short.

Select a cell and start typing to replace its value, or press F2 to edit it. Enter saves and moves down. Tab saves and moves right. Hold Shift to reverse direction, or press Escape to cancel. Use **Save** or Cmd/Ctrl+S to save in place. Copy a range with Cmd/Ctrl+C to put tab-separated data on the clipboard. Paste into one cell at a time. If another application changed the workbook, reload the file and review the latest values before trying again.

### Troubleshoot slide rendering

If your slides are JavaScript modules, edit the source in Canvas and export a PowerPoint deck from your slide project. Open the exported deck in the explorer to view it. Opening a source file never runs the module.

The server draws slides for `cowork/workspace/presentation/preview` with the same code as the editor and the agent tools. A notice under the preview names anything that a slide leaves out. A font that is not installed is replaced by a similar one, which can move line breaks. The old `.ppt` format shows text and pictures only, and cannot be edited.

## Agent tools

Each Office format has four tools. `<format>_read` returns structure and text, `<format>_edit` applies a list of operations, `<format>_create` makes a new file, and `<format>_render` returns pictures of pages, slides, or ranges.

| Files | Tools | Skill |
| ----- | ----- | ----- |
| Word | `doc_read`, `doc_edit`, `doc_create`, `doc_render` | `documents` |
| Excel and CSV | `sheet_read`, `sheet_edit`, `sheet_create`, `sheet_render` | `spreadsheets` |
| PowerPoint | `slides_read`, `slides_edit`, `slides_create`, `slides_render` | `presentations` |
| PDF | `pdf_text`, `pdf_render`, `pdf_find`, `pdf_pages`, `pdf_annotations`, `pdf_forms`, `pdf_content`, `pdf_redact`, `pdf_document`, `pdf_export` | [`pdfs`](../../skills/pdfs/SKILL.md) |
| Word, Excel, and PowerPoint to PDF | `office_to_pdf` | [`pdfs`](../../skills/pdfs/SKILL.md) |

- An edit writes to a new `output`, or to the file itself with `in_place: true`. What an edit does not understand stays in the file as it was. An operation that is not supported fails with a reason and changes nothing.
- One render call returns at most 8 pictures. The answer names anything that the drawing leaves out.
- `office_to_pdf` keeps text selectable and embeds the fonts. It never replaces an existing file.
- The general tools know these formats too. `read` returns the text of an Office or PDF file, `grep` searches in it, and `webFetch` names the right tools for one that it downloads. `write` and `edit` refuse these formats and name the right tool.
- The Office and PDF tools mark text and pictures from a file as untrusted before a model sees them. Reads and writes go through the same sandbox rules, approvals, and locks as other files.
- The tools are deferred, so a model finds them with tool search or through the skill. See [tool calling](tool-calling.md).

### Skills that the built-in ones replace

Cowork used to install the `workspace-tools` plugin, whose skills need LibreOffice and Python. New installs no longer get it. In an existing install, the built-in skills take the place of its `documents`, `pdf`, `presentations`, and `spreadsheets` skills:

- The files stay. The skill catalog marks the old skills as shadowed by the built-in ones.
- To use an old skill again, set it to `true` under `skills` in `~/.cowork/config/plugins.json`, for example `"workspace-tools:pdf": true`. The app has no switch for a single skill of a plugin.
- A saved name such as `workspace-tools:pdf` in an agent profile or a message leads to the built-in skill.
- Other skills in the plugin, skills that you wrote, and plugins from other sources are not affected.
- When built-in skills are turned off, the old skills are used as before.

## How pages are drawn

The [`cowork-office`](../../crates/cowork-office/) crate reads and writes the formats. Each format turns a file into pages of simple drawing steps: paths, glyphs, pictures, groups, shadows, and links. [`render`](../../crates/cowork-office/src/render/) draws those steps as pixels, PNG, or PDF, so a preview, a picture for a model, and an exported PDF come from the same layout.

- **Fonts:** Installed fonts are used first, then metric-compatible or similar ones, then the bundled Noto Sans. A missing font can move line and page breaks compared with Office.
- **Pictures:** PNG, JPEG, GIF, BMP, WebP, TIFF, SVG, EMF, and WMF. EMF+ records, and metafile text that is stored as glyph numbers, are left out.
- **PDF:** Pictures are reduced to 220 dpi, and photos are stored as JPEG. Shadows become pictures. A font that cannot be embedded is drawn as shapes, so its text cannot be selected.
- **Untrusted files:** Archive entries, picture sizes, nesting, and drawing steps are limited. Nothing in a file is run, and no external file or address is opened.

## Implementation

- [Office tools](../../crates/cowork-tools/src/office_tools/) and [PDF tools](../../crates/cowork-tools/src/pdf_tools.rs) are what agents call. [Document text](../../crates/cowork-tools/src/document_text.rs) serves `read`, `grep`, and `webFetch`.
- [Skill replacement](../../crates/cowork-tools/src/replaced_skills.rs) decides when a built-in skill takes the place of an older one.
- [Authorized workspace reads](../../crates/cowork-desktop/src/native/file_preview_read.rs) check and cap file reads.
- [Native preview components](../../crates/cowork-desktop/src/views/preview/) render documents, spreadsheets, and presentations.
- [Word editing](../../crates/cowork-office/src/docs/session/) holds the caret, the selection, undo, and every edit, without any user interface. The [desktop editor](../../crates/cowork-desktop/src/views/preview/office/word/) draws its pages and sends it keys and clicks. It gets the whole file from the workspace server, and sends the whole edited file back, which the server checks before it replaces the original.
- [Slide editor](../../crates/cowork-desktop/src/views/preview/office/slides/) keeps the whole presentation in the app and saves it through the workspace server.
- [Workspace RPC handlers](../../crates/cowork-server/src/office_backups_imports_routes.rs) handle document saves, spreadsheet patches, and presentation rendering.
- The [task artifact service](../../crates/cowork-harness/src/tasks/preview_diff.rs) separately previews and compares saved artifact versions.
