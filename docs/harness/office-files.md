# Office and PDF files

People open and edit these files in the desktop viewer. Agents work on the same files with built-in tools and skills. Both use code that ships with Cowork, so a file can be read, drawn, changed, or exported without Microsoft Office, LibreOffice, Python, or Node.

## In the desktop app

Open a file from the workspace explorer or a link in chat. Cowork can display a preview beside the conversation or use the available window when space is tight. Large files may show only a bounded preview. Check the notice in the viewer before relying on the displayed content.

| Format                                             | What you can do                                                                                                                                                                                                                | Fidelity and requirements                                                                                                                                                                                                                                                                                                                                                                                                                             |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PDF                                                | Change pages, zoom, select and copy text, search (`Cmd/Ctrl+F`), follow links, run OCR on scans, highlight/underline/strike through text, add or edit sticky notes, rotate or delete pages, and undo/redo/save (`Cmd/Ctrl+S`). | Darkline's `reader-core`, `reader-ocr`, and `reader-ops` read the opened snapshot, render progressively with 512 px CPU tiles, recognize scanned text with Apple Vision / Windows OCR / PP-OCR, and save standard PDF annotations atomically. Saved annotations and edits are also visible and editable by the agent via `pdf_*` tools (`reader-mcp`). |
| Word (`.docx`, `.docm`) | Read real pages with headers, footers, pictures, tables, footnotes, and comments. Zoom, select and copy text, search, and follow links. Edit in the page. | Cowork lays out the pages itself. Line and page breaks can differ from Word when a font is missing or a feature is not drawn. |
| Older Word formats (`.doc`, `.rtf`, `.odt`) | The same as a `.docx`, including editing. Saving makes a new `.docx` next to the file, which is never changed. | Cowork makes a `.docx` from the file in memory and works on that. A note says what it leaves out, such as a picture that can't be read. Headers, footers, notes, comments, and tracked changes come along. Equations in a `.rtf` file become plain text, and embedded objects become pictures. The macros of a `.doc` [can come along](#macros-of-older-files). Files with a password are refused. A document over the [limits](#long-documents) shows as text and can't be edited. |
| Excel (`.xlsx`, `.xlsm`, `.xltx`, `.xltm`, `.xlam`), CSV, and TSV | Edit cells, formulas, and ranges, change formats, rows, columns, and sheets, and send a range to chat. | Sheets are drawn by Cowork with their formats, conditional formats, charts, and pictures. Each change is saved right away through the workspace server, which checks the version of the file. CSV and TSV files hold values only. |
| Older Excel and OpenDocument spreadsheets (`.xls`, `.xlt`, `.xla`, `.xlsb`, `.ods`) | The same as an `.xlsx`, including editing and running macros. Saving makes a new file next to the old one, which is never changed. | Cowork makes an `.xlsx` from the file in memory and works on that. See [Older workbooks](#older-workbooks). Password-protected workbooks are refused. |
| PowerPoint (`.pptx`, `.pptm`, `.ppsx`, `.potx`, `.ppt`, `.pps`, `.pot`) | Browse slides in the grid or filmstrip. Edit slides, shapes, text, tables, notes, animations, transitions, video, and sound, and present full screen. Old files are [saved as new ones](#old-powerpoint-files). | Slides are drawn by Cowork with their theme, layouts, shapes, tables, and charts. No Office application is needed. |
| Markdown and source files                          | Switch between editing and previewing supported text files.                                                                                                                                                                    | Choose **Edit** in the preview. Turn on **Canvas** in **Settings → Desktop → Optional features** to open supported files in Canvas automatically.                                                                                                                                                                                                                                                                                                     |

### Edit a Word document or PowerPoint deck

Open the file and choose **Edit**. Changes stay in the editor until you save them. Use **Save** or Cmd/Ctrl+S, then **Done** to return to the preview. In Word, you can go on typing during a save. **Save As** creates a new file with the same extension in this workspace, or a `.docx` or `.docm` when the original is a `.doc`, `.rtf`, or `.odt` file. For those files, and for [old PowerPoint files](#old-powerpoint-files), **Save as new file** picks a free name next to the original. Choose a name that is not already in use. If the original changed on disk, the server blocks the save and keeps your draft open. **Save a copy** writes your edits under a new name, also when the original was moved or deleted. **Reload** discards them.

- In Word, click in the page and type. The toolbar sets the paragraph style, font, size, bold, italic, underline, strikethrough, colors, lists, alignment, and indents. **Insert** adds a table, a picture, a link, a comment, or a page break. When the caret is in a table, **Table** adds and deletes rows and columns, and Tab goes to the next cell. Undo and redo cover the whole document. Cmd/Ctrl+F opens find and replace.
- In Word, **Review** turns on change tracking, shows or hides tracked changes, and accepts or rejects all of them. Comments and tracked changes are listed beside the pages, or below them in a narrow window, where each change can be accepted or rejected by itself. They carry the name of the account that is signed in to the computer. The two halves of a tracked move are accepted or rejected together.
- In Word, content that you cut or copy and paste keeps its formatting, pictures, tables, and footnotes. In another document that is open in Cowork, styles with the same name take on the look of that document. Styles and lists that it doesn't have come along. Comments and page settings stay behind. When something cannot be pasted again, the cut is refused with a reason.
- Text from web pages and other apps is pasted with its headings, lists, tables, links, and pictures. Pictures that are only on the web are left out, and a message says so. Cowork doesn't download anything. Cmd/Ctrl+Shift+V pastes plain text. Other apps get the formatting of what you copy here.
- In PowerPoint, click a shape on the slide to select it. Drag to move it, use the handles to resize or turn it, and use the arrow keys to nudge it. Shift-click selects several shapes. A second click on a group selects the shape inside it. Guides show when a shape lines up with the slide or with another shape. Lines that are attached to a shape follow it.
- In PowerPoint, Cmd/Ctrl+C, X, V, and D copy, cut, paste, and duplicate the selected shapes, on the same slide, on another one, or in another deck. When no shape is selected, they work on the slides chosen in the list. Click a slide to choose it, and hold Shift or Cmd/Ctrl to choose several. Charts, pictures, links, and notes come along. Copies take on the colors and fonts of the deck they are pasted into, and slides bring their layout when the deck has none like it. Text from another app becomes a text box with its bold words, lists, colors, and links in the font of the deck. Cells become a table, and pictures stay pictures. Cmd/Ctrl+Shift+V pastes only the text.
- Double-click a shape, a text box, or a table cell to type in it. Tab goes to the next cell, or changes the level of a list item. With only a caret, bullets, levels, and alignment change that paragraph, and bold, italic, and the like change the word at the caret. Escape returns to the shape. Text that cannot be put on the slide stays open, with the reason. While you type, the text has one size and simple line spacing. The slide shows the exact look when you finish.
- The toolbar has slides and layouts, text boxes, shapes, lines, pictures, tables, charts, fonts, colors, and alignment. The Arrange button lines shapes up, spaces them evenly, groups them, and changes which one is in front. Cmd/Ctrl+G groups, and with Shift it ungroups. Cmd/Ctrl+] and [ bring a shape forward or send it back. Right-click a shape or a slide in the list for its commands. Alt with the up or down arrow also moves a slide.
- Type speaker notes below the slide. The play button starts the slide show from the current slide, and Escape ends it. A click, Space, or the right arrow plays the next animation or goes to the next slide, and the left arrow goes back one step. Undo and redo cover the whole presentation and keep working after a save.
- The **Animations** button opens a panel for what moves on the slide. Select a shape and choose **Add animation**. Then set how it starts, its direction, duration, delay, and repeats, and whether it goes paragraph by paragraph. **Text** makes words or letters move one after the other, and **Bounce end** lets a shape swing around its new place. What the slide's layout moves is played too, before the slide's own animations. The arrows change the order. The same panel sets the slide's transition, for this slide or for all. All transitions of PowerPoint are there. **Morph** moves what both slides have, such as the shapes of a duplicated slide, and its text as a whole or by word or letter. Both can have a sound, which has to be a WAV file, as in PowerPoint. It can stop the sound before it, and the sound of a transition can repeat until the next one. The play button plays the slide in the editor. When the system is set to reduce motion, shapes and slides change without moving.
- **Insert** > **Video or sound** adds a file, and so does pasting one. MP4, MOV, M4V, M4A, MP3, and WAV can be added. A file that would make the presentation too large to edit is linked instead, if it is in this workspace. Keep it next to the presentation, since it does not go along when you send the presentation to someone. Select the video or sound to play it, and to set its start, volume, loop, trim, fades, and full screen in the panel. The preview has play buttons too.
- Play a video or sound in the editor and pause it to set a bookmark there in the panel. An animation can start at a bookmark: choose it under **Start**. For a video, **Use this moment as the picture** makes that frame the picture that shows until it plays. **Add captions** takes a WebVTT file (`.vtt`), one for each language. In a slide show, press C to change the language of the captions or to turn them off.
- Videos that are online do not play here. Cowork names the address and opens it in your browser only when you ask. Linked files play only from inside this workspace.
- Chart data, theme colors and fonts, crops, and alternative text are changed through the agent. An animation that has no name here plays by the steps in the file and stays as it is.
- Playing video and sound uses what the system has: AVFoundation on macOS, Media Foundation on Windows, and GStreamer on Linux. On Linux, the `.deb` asks for the GStreamer packages it needs, and the AppImage has its own GStreamer and FFmpeg inside, for MP4 (H.264, H.265, and AAC), WebM, MP3, and WAV files (see the [bundling guide](../bundling-guide.md)). Windows N editions need the Media Feature Pack. When a player or a codec is missing, the slide keeps the picture that stands for the video, and a message says what to install.
- Files over 28 MB and digitally signed files can be viewed but not edited. Any change would break the signature, so remove it in Word or PowerPoint first.
- Cowork keeps the other contents of the Office file as they were, including parts that it does not draw. An edit that it cannot make is refused with a reason. In Word documents, use the original application to move graphics or to change text boxes, protected controls, and dynamic fields.

### Long documents

Documents, presentations, and PDFs with thousands of pages open with all of their formatting. The first pages of a long document show at once, and the rest are laid out in the background. Until that is done, the page count has a plus sign, as in **Page 1 of 136+**. You can read, search, and type in the meantime. After an edit, Cowork lays out again only what changed. Page numbers, the total number of pages, and references to pages are right once the plus sign is gone.

These limits protect the computer from damaged and hostile files. Ordinary files stay far below them.

| What | Limit |
| ---- | ----- |
| Size of a Word document | 100 MB to view, 28 MB to edit |
| Text of a Word document, with its markup | 128 MB, and 1,000,000 paragraphs |
| Pages of a Word document | 20,000. Later pages are left out. |
| Size of a presentation | 100 MB to view, 28 MB to edit |
| Slides of a presentation | 10,000, or 1,000 in a new one that the agent makes |
| Size of a PDF | 256 MB |

A document of 2,000 pages takes about 1 GB of memory while it is open. Undo keeps up to 300 steps, and fewer when they need more than about 256 MB, but always at least 10.

### Edit Markdown and code

Choose **Edit** to work on the source and **Preview** to check the result. Use Cmd/Ctrl+B, I, or K for bold, italic, or a Markdown link. Enter continues lists and task checkboxes. Press Enter on an empty list item to end the list. In code, Enter follows the current indentation. Large files use simpler highlighting and wrapping to keep typing responsive.

### Work with a spreadsheet

There is no separate edit mode. Select cells and change them. Every change is saved when you make it, and the line below the grid says when a save is under way or did not work.

- **Select:** Click a cell and drag, or Shift-click the opposite corner. Click a column letter or row number for all of it. Shift with the arrow keys extends the selection, and Cmd/Ctrl with an arrow key goes to the edge of the data. The line below the grid shows the sum, average, and count.
- **Type:** Start typing to replace a value, or press F2 or double-click to change it. Enter moves down and Tab moves right. Shift reverses the direction, and Escape gives up the value. A cell with the Text format keeps what you type as text, and a plain number typed into a percent cell is a percentage. While you type a formula, click or drag over cells to put them in it. Cmd/Ctrl+Enter puts a value in all selected cells.
- **Copy and fill:** Cut, copy, and paste ranges, also to and from other applications, with colors, borders, merged cells, and links. Notes move along when you cut cells and paste them on another sheet. Cmd/Ctrl+Shift+V pastes only values. When you cut and paste cells, formulas everywhere in the workbook follow them. Drag the corner of the selection to fill, or use Cmd/Ctrl+D to fill down and Cmd/Ctrl+R to fill right. Formulas adjust to their new place. After any other change to the workbook, pasting copied cells puts in only the values that they showed. Dates, and numbers with an even step, continue as a series.
- **Charts and pictures:** Select cells and choose **Insert chart**. Click a chart to change its type, title, or data range. The button beside them opens the legend, data labels, axis titles, and colors. Drag a chart to move it, or use its handles or Shift with the arrow keys to resize it. Pictures can be moved, resized, and deleted in the same way. Cmd/Ctrl+C, X, V, and D copy, cut, paste, and duplicate a chart or picture, also to another sheet or workbook. A chart in another workbook keeps the values it shows and a link to the first one. On a slide it becomes a chart of that deck, and in Word and other applications a picture. Pictures that you copy elsewhere, and picture files, can be pasted into a sheet. While one is selected, typing does not change any cell.
- **Pivot tables:** Select a cell in your data and choose **Insert pivot table**. Put it on a new sheet or at the cell that you choose. Click a pivot table to show its fields beside the cells, or below them in a narrow window. The plus buttons add fields to the filters, columns, rows, and values. Click a field to sort it by name or by a column of values, choose its items, filter it by date, name, value, or the top 10, group dates and numbers, move it, or remove it. Click a value to change how it is summarized or what it is compared with. The menu at the top also adds calculated fields. After the data changes, choose **Refresh**. The menu beside it changes the data, the layout, and the totals, and deletes the pivot table. Cells in a pivot table can be formatted but not typed over. When it needs more room and other cells are in the way, nothing changes until you move them or choose **Replace**. When the data is in another workbook or came from a database, everything still works with the copy of the data in the file. **Refresh** then asks for a workbook or CSV file with new data. Cowork never opens the linked file by itself and never contacts a database. The link stays in the file for Excel. When the file has no copy of the data, refresh it from a file first. Pivot tables on a data model or an OLAP cube can only be changed in Excel, and the panel says so.
- **Slicers and timelines:** Click a field of a pivot table and choose **Add slicer**, or **Add timeline** for a field with dates. In a table, right-click a cell and choose **Add slicer for** its column. Click a button of the slicer to show only that item. Cmd/Ctrl-click, or the button with the check marks, chooses several, and Shift-click chooses everything in between. In a timeline, drag over the days, months, quarters, or years. The funnel shows everything again. Drag the caption to move a slicer. While it is selected, the card below it changes its caption, columns, and colors, and says which pivot tables it filters. Several pivot tables with the same data can share one slicer.
- **Format:** The toolbar has number formats, decimals, bold, italic, underline, colors, alignment, wrapping, merging, borders, and a sum. These need an Excel file. With several cells selected, the sum goes into the first empty cell after the numbers.
- **Rows, columns, and sheets:** Right-click cells or headings to insert, delete, hide, or sort, and to freeze rows and columns. Drag the edge of a heading to resize it, or double-click the edge to fit it. Right-click a sheet tab to rename or delete the sheet.
- **Find and replace:** Cmd/Ctrl+F finds text in what the cells of the sheet show and in their formulas. Enter goes to the next match and Shift+Enter to the one before.
- **Macros:** In a workbook with macros, **Macros** in the toolbar lists them, shows their code, and runs one. See [Run a macro](#run-a-macro) and [Turn on macros](#turn-on-macros).
- **Undo:** Undo and redo cover up to 100 changes since you opened the file, also after they are saved. For very large files it can be fewer, but always at least the last one.
- **Ask agent** adds the sheet name, cell addresses, and values to your chat draft. Review the draft before sending. Large selections include a notice when the values are cut short.

Formulas that depend on a change are calculated again. A formula with a function that Cowork does not know, or one that takes too much work, keeps its last value, and Excel calculates it when it opens the file. If something else changed the file, your change is not saved and stays on screen. Load the file to see the other changes. When you open another file, the changes to this one are saved first. A file that is marked read-only on your computer cannot be changed here. Spreadsheets open up to 100 MB. A larger workbook does not open here, and a larger CSV file shows only its first 100 MB and is read-only. Split such a file into smaller ones. When a large file takes a while to open, a notice shows how far it is, and **Cancel** stops it. Changes to a large file are made in the background, so you can keep scrolling.

Groups with names of your own and pivot table styles are changed through the agent. Diagrams, slicers, and form controls cannot be copied, except as a picture.

### Older workbooks

Cowork opens `.xls` (also from Excel 5 and 95), `.xlsb`, and `.ods` files by converting them to the current Excel format in memory. The editor, the drawing, and the agent tools all work on the converted workbook.

- Your changes stay in the open copy until you choose **Save as new file** or press **Cmd+S** or **Ctrl+S**. That makes an `.xlsx` next to the original (`.xltx` for `.xlt`), and editing goes on in the new file, which saves each change right away. When the name is taken, the new file gets a number, such as `Plan 2.xlsx`. If you close the file first, Cowork asks what to do with your changes.
- For a file with macros, saving asks. **Keep macros** makes an `.xlsm` (`.xltm` for `.xlt`, `.xlam` for `.xla`), and **Leave out macros** makes an `.xlsx`. A digital signature does not come along. Macros of LibreOffice are left out.
- Values, formulas, number formats, fonts, fills, borders, sizes, merged cells, frozen panes, conditional formats, validation, names, links, comments, filters, print settings, protection, pictures, charts, and shapes come along. A formula that cannot be read keeps its value.
- A note above the cells, and the answers of the agent tools, name what the new file of this workbook does not keep. Pivot tables become ordinary cells with their values, slicers are left out, and embedded objects become pictures. Form controls are left out or become plain shapes, and data connections do not come along. From files before Excel 97, pictures, shapes, and charts are left out.
- Files with a password are refused. Remove the password in the program that made the file first.

### Run a macro

Cowork runs VBA macros with its own interpreter, so Excel is not needed. No macro starts by itself when you open, change, or save a file, unless you [turned macros on](#turn-on-macros) for that open workbook. Choose **Macros** in the toolbar and **Run**, or click a button on the sheet that has a macro. Cowork asks first and names the macro and the file.

- Messages and questions of the macro are shown in the app, and so is what it prints with `Debug.Print`. **Stop** ends it.
- A form of the macro opens as a window over the sheet, with its text boxes, lists, check boxes, tabs, and buttons. You can move it, and use it with the mouse or the keyboard as in Excel. When the macro does not wait for the form, you can use the sheet beside it. A control from another maker shows only a box with its name, and Cowork never loads the code for it.
- The macro works on a copy. When it finishes, all its changes are saved as one change that a single undo takes back. When it fails or is stopped, nothing changes, and a message names the module, the line, and the reason.
- A macro can use its own workbook only. Files, other workbooks, programs, the network, the registry, the environment, `Declare` calls, and every `CreateObject` class except `Scripting.Dictionary` are refused with an error that says so. Time, steps, memory, call depth, and output are limited.
- The VBA language and the usual objects of Excel work: ranges, formats, sorting, filters, find and replace, subtotals, outlines, names, tables, sheets, charts, pivot tables, notes, shapes, validation, protection, links, and page setup. The error names what is missing. These do not work: radar, surface, bubble, and stock charts, error bars, pictures, slicers, and form controls that a macro adds, grouped shapes, `AddressOf`, and regular expressions with back-references.
- A chart with depth is made flat, and shadows and gradients of charts are left out. A note says so.
- Macros obey the protection of a sheet. Your own changes and those of the agent do not.
- Macros in `.xls`, `.xlsb`, and `.xla` files work the same way, with the same questions first, and so do their forms and events. What they change goes into the new file when you save.

### Turn on macros

Some workbooks have code that runs when something happens, such as a change of a cell. It runs only after you choose **Macros**, **Turn on macros**, and say yes. The question lists when the code would run.

- Your yes is for this workbook until you close it. Cowork does not remember it. It also ends when the code of the macros changes, whoever changed it.
- While macros are on, the line below the grid says so, and **Turn off** ends them and closes their forms.
- What the code changes joins your edit, so one undo takes back both. Undo and redo do not start code.
- Code hears about changed cells, calculation, the selection, other sheets, charts in use, double-clicks, right-clicks, and links, and about saving with **Cmd+S** or **Ctrl+S** and closing. It cannot stop Cowork from saving your changes, and it is not asked when you quit the app. When code wants to keep the workbook open, turn macros off to close it.
- With `OnKey` and `OnTime`, code can take over keys and start later while the workbook is open.
- When the code fails, your edit stays, and you can look at the code or turn macros off. **Stop** ends code that takes too long.
- Edits by the agent and by other programs do not start code.

### Edit macro code

Choose **Macros** and **Edit code** to see the modules of an `.xlsm` or `.xltm` file: those of the workbook and its sheets, modules, classes, and forms. You can change their code, and add, rename, and delete modules and classes. Find is **Cmd+F** or **Ctrl+F**.

- A mistake in the code is shown with its line. You can save anyway, as in Excel.
- **Save** puts all changed code into the workbook as one change. Undo in the workbook takes it back. If something else changed the file, the code is not saved and stays on screen.
- **Run** saves the code first and then asks as described in [Run a macro](#run-a-macro). It takes the macro that the cursor is in.
- An `.xlsx` file cannot hold macros. For its first macro, right-click a sheet tab and choose **Add a macro**. Cowork saves a copy with the same name as an `.xlsm` next to it and opens that. The `.xlsx` stays as it is.
- Protected code is closed until you enter its password. Cowork compares the password with what the file stores, and does not guess or remove it. Changed code stays protected. The macros can be listed and run without the password, as in Excel. Projects that are closed without a password, or whose protection is damaged, stay closed.
- A digital signature is only valid for the code that was signed. Cowork says so before the first change, and removes the signature when the code changes. Sign the macros again in Excel if you need that.
- Cowork writes the source text and leaves out the compiled copy that Office keeps next to it. Office makes that again when it opens the file. References, forms, and settings of the project stay as they are. The design of a form cannot be changed here.

### Troubleshoot slide rendering

If your slides are JavaScript modules, edit the source in Canvas and export a PowerPoint deck from your slide project. Open the exported deck in the explorer to view it. Opening a source file never runs the module.

The server draws slides for `cowork/workspace/presentation/preview` with the same code as the editor and the agent tools. A notice under the preview names anything that a slide leaves out. A font that is not installed is replaced by a similar one, which can move line breaks. Old `.ppt` files are [converted first](#old-powerpoint-files).

## Agent tools

Each Office format has four tools. `<format>_read` returns structure and text, `<format>_edit` applies a list of operations, `<format>_create` makes a new file, and `<format>_render` returns pictures of pages, slides, or ranges.

| Files | Tools | Skill |
| ----- | ----- | ----- |
| Word | `doc_read`, `doc_edit`, `doc_create`, `doc_render` | `documents` |
| Excel and CSV | `sheet_read`, `sheet_edit`, `sheet_create`, `sheet_render`, `sheet_macros`, `sheet_edit_macros`, `sheet_run_macro` | [`spreadsheets`](../../skills/spreadsheets/SKILL.md) |
| PowerPoint | `slides_read`, `slides_edit`, `slides_create`, `slides_render` | `presentations` |
| PDF | `pdf_text`, `pdf_render`, `pdf_find`, `pdf_pages`, `pdf_annotations`, `pdf_forms`, `pdf_content`, `pdf_redact`, `pdf_document`, `pdf_export` | [`pdfs`](../../skills/pdfs/SKILL.md) |
| Word, Excel, CSV, and PowerPoint to PDF | `office_to_pdf` | [`pdfs`](../../skills/pdfs/SKILL.md) |

- An edit writes to a new `output`, or to the file itself with `in_place: true`. What an edit does not understand stays in the file as it was. An operation that is not supported fails with a reason and changes nothing.
- The `doc_*` tools also open `.doc`, `.rtf`, and `.odt` files. `doc_edit` saves those as a new `.docx`, or as a `.docm` to keep the macros of a `.doc`. For old presentations, `slides_edit` does the same with `.pptx` and `.pptm`. For `.xls`, `.xlsb`, and `.ods` files, `sheet_edit`, `sheet_edit_macros`, and `sheet_run_macro` need an `output` that ends in `.xlsx`, or in `.xlsm` to keep macros. They refuse `in_place`.
- One render call returns at most 8 pictures. The answer names anything that the drawing leaves out.
- `sheet_macros` lists macros and reads their code. `sheet_edit_macros` changes the code as described in [Edit macro code](#edit-macro-code), and its question shows the new code. `sheet_edit` refuses such changes. `sheet_run_macro` runs one with the limits described in [Run a macro](#run-a-macro). The agent gives the answers to its questions and forms in advance. When one is missing, nothing is saved, and the answer lists the controls of the form. Code for events does not run. Each run and each change of code needs the same approval as a risky command, and the question names the macro, the file, and where the result goes. The result is saved only when the file is still the one that was approved.
- `office_to_pdf` keeps text selectable and embeds the fonts. It never replaces an existing file.
- The general tools know these formats too. `read` returns the text of an Office or PDF file, `grep` searches in it, and `webFetch` names the right tools for one that it downloads. `write` and `edit` refuse these formats and name the right tool.
- `slides_read` lists the animations, transition, video, and sound of a slide. `slides_edit` can add and change all of them. `slides_render` draws slides without motion.
- The Office and PDF tools mark text and pictures from a file as untrusted before a model sees them. Reads and writes go through the same sandbox rules, approvals, and locks as other files.
- The tools are deferred, so a model finds them with tool search or through the skill. See [tool calling](tool-calling.md).

### Old PowerPoint files

Cowork opens the format of PowerPoint 97-2003 (`.ppt`, `.pps`, and `.pot`) by converting it to the current one in memory. The preview, the editor, and the agent tools all work on that converted deck, so shapes, text, tables, masters, notes, comments, links, sounds, transitions, and animations come along like in any other deck.

- Cowork does not write the old format. **Save as new file** puts the deck into a `.pptx` next to the original (`.ppsx` for `.pps`, `.potx` for `.pot`), and editing goes on in the new file. The old file is never changed. When the name is taken, the new file gets a number, such as `Plan 2.pptx`.
- `slides_edit` takes an old file with an `output` that ends in `.pptx`, `.ppsx`, or `.potx`. It refuses `in_place`.
- A note above the slide, and `left_out` in the answers of the tools, name what the new file does not keep. [Macros](#macros-of-older-files) can come along. Animations of single parts of a chart are left out, and a random effect of PowerPoint 97 becomes one fixed effect for each shape. Charts and other embedded objects show the picture that the old file has of them, and can be opened in PowerPoint.
- Files with a password are refused. Remove the password in PowerPoint first.
- A `.pot` file can also be a list of translations. Cowork looks at the contents to tell them apart, and `read`, `write`, and `edit` treat it as text.

### Macros of older files

A `.doc` or `.ppt` file can have macros. The new file keeps them only when its type allows macros.

- **Save as new file** asks. **Keep macros** makes a `.docm` (or `.pptm`, `.ppsm`, `.potm`), and **Leave out macros** makes a `.docx` (or `.pptx`, `.ppsx`, `.potx`). With **Save As**, and with the `output` of the agent tools, the extension decides.
- The whole VBA project comes along, with its forms, references, and password. So do the keyboard shortcuts that run macros in Word, and the buttons that run them in PowerPoint. A digital signature does not, and neither do custom toolbars. A note says so.
- Cowork keeps these macros and never runs them. Only macros in workbooks [can be run](#run-a-macro). Editing a `.docm`, `.dotm`, `.pptm`, `.ppsm`, or `.potm` file leaves its macros as they are.
- Damaged macros are left out with a note, and the rest of the file still opens.

### Skills that the built-in ones replace

Cowork used to install the `workspace-tools` plugin, whose scripts need LibreOffice and Python. New installs no longer get it. The marketplace keeps it for Cowork 1.4.0 and older, but this version does not offer it: **Browse** under **Settings > Tool Access** marks it as built into Cowork. In an existing install, the built-in skills take the place of its `documents`, `pdf`, `presentations`, and `spreadsheets` skills:

- The files stay. The skill catalog marks the old skills as shadowed by the built-in ones, and the list of plugins says **Built into Cowork** and offers no updates. The plugin can be removed.
- To use an old skill again, set it to `true` under `skills` in `~/.cowork/config/plugins.json`, for example `"workspace-tools:pdf": true`. The app has no switch for a single skill of a plugin.
- A saved name such as `workspace-tools:pdf` in an agent profile or a message leads to the built-in skill.
- Other skills in the plugin, skills that you wrote, and plugins from other sources are not affected.
- When built-in skills are turned off, the old skills are used as before.

### Keep both generations of skills in step

The plugin has a copy of the built-in skills in `native/`, for an install where somebody turned an old skill on. After you change one of the four skills here, copy it to [`mweinbach/cowork-skills-plugins`](https://github.com/mweinbach/cowork-skills-plugins/tree/main/plugins/workspace-tools). Its README has the commands.

## How pages are drawn

The [`cowork-office`](../../crates/cowork-office/) crate reads and writes the formats. Each format turns a file into pages of simple drawing steps: paths, glyphs, pictures, groups, shadows, and links. [`render`](../../crates/cowork-office/src/render/) draws those steps as pixels, PNG, or PDF, so a preview, a picture for a model, and an exported PDF come from the same layout.

- **Fonts:** Installed fonts are used first, then metric-compatible or similar ones, then the bundled Noto Sans. A missing font can move line and page breaks compared with Office.
- **Pictures:** PNG, JPEG, GIF, BMP, WebP, TIFF, SVG, EMF, WMF, and PICT. EMF+ records, and metafile text that is stored as glyph numbers, are left out.
- **PDF:** Pictures are reduced to 220 dpi, and photos are stored as JPEG. Shadows become pictures. Links to web pages work, and so do links between slides when both are in the PDF. A font that cannot be embedded is drawn as shapes, so its text cannot be selected.
- **Untrusted files:** Archive entries, picture sizes, nesting, and drawing steps are limited. Nothing in a file runs by itself. Macros run only after a person agrees, to one run or to all code of the open workbook, and they cannot reach anything outside it. No external file or address is opened, except a file that a person or the agent names for a pivot table, and a video or sound in a presentation that links to a file inside the workspace.

## Implementation

- [Office tools](../../crates/cowork-tools/src/office_tools/) and [PDF tools](../../crates/cowork-tools/src/pdf_tools.rs) are what agents call. [Document text](../../crates/cowork-tools/src/document_text.rs) serves `read`, `grep`, and `webFetch`.
- [Skill replacement](../../crates/cowork-tools/src/replaced_skills.rs) decides when a built-in skill takes the place of an older one.
- [Authorized workspace reads](../../crates/cowork-desktop/src/native/file_preview_read.rs) check and cap file reads.
- [Native preview components](../../crates/cowork-desktop/src/views/preview/) render documents, spreadsheets, and presentations.
- [Spreadsheet engine](../../crates/cowork-office/src/sheets/) reads, calculates, changes, and draws workbooks for the app, the server, and the tools.
- [Spreadsheet editor](../../crates/cowork-desktop/src/views/preview/sheet/) draws the visible part of a sheet and sends each change to the workspace server.
- [Older workbooks](../../crates/cowork-office/src/sheets/older/) become an `.xlsx` in memory, with a reader for each format.
- [Older Word formats](../../crates/cowork-office/src/docs/convert.rs) become a `.docx` in memory. After that, everything that works on a `.docx` works on them.
- [Macros](../../crates/cowork-office/src/sheets/vba/) reads VBA projects and runs macros, with their [forms](../../crates/cowork-office/src/sheets/vba/forms/) and events, on a copy of the workbook. The result is a list of the same operations that other edits use.
- [Word layout](../../crates/cowork-office/src/docs/layout/) first decides what goes on each page and paints a page only when someone looks at it. It keeps every paragraph and table that it has laid out, so after an edit only the changed ones are done again. [Reading](../../crates/cowork-office/src/docs/reading.rs) does the same with the content of the file.
- [Word editing](../../crates/cowork-office/src/docs/session/) holds the caret, the selection, undo, and every edit, without any user interface. The [desktop editor](../../crates/cowork-desktop/src/views/preview/office/word/) draws its pages and sends it keys and clicks. It gets the whole file from the workspace server, and sends the whole edited file back, which the server checks before it replaces the original.
- [Slide editor](../../crates/cowork-desktop/src/views/preview/office/slides/) keeps the whole presentation in the app and saves it through the workspace server. [Animations and media](../../crates/cowork-office/src/slides/motion/) are read and timed in `cowork-office`. The editor only draws each moment and plays the files.
- [Workspace RPC handlers](../../crates/cowork-server/src/office_backups_imports_routes.rs) handle document saves, spreadsheet patches, and presentation rendering.
- Two examples measure large files: `cargo run --release -p cowork-office --example long_documents` for documents and presentations, and `--example big_workbooks` for spreadsheets. Each can make its own test files. Run one without arguments to see how to use it.
- The [task artifact service](../../crates/cowork-harness/src/tasks/preview_diff.rs) separately previews and compares saved artifact versions.
