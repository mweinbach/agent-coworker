---
name: pdfs
description: Use when a PDF is the input or the result. Read, search, summarize, or OCR a PDF; merge, split, reorder, or rotate pages; highlight, comment, or sign; fill or build forms; change text or pictures; add watermarks or page numbers; redact; or save a Word, Excel, or PowerPoint file as PDF.
---

# PDFs

The built-in `pdf_*` tools are enough for everything here, and they work on every computer. A Python library such as pypdf or pdfplumber is fine too when it is installed and a script is the better way, for example to pull tables out of many files. Do not install anything unless the user agrees, and end with `pdf_render` in any case, to see the file as the user will. If the `pdf_*` or `office_to_pdf` tools are not in your tool list, search for them first. Some tools stay hidden until you look for them.

## Workflow

1. **Read.** Use `pdf_text` for the words and `pdf_render` to see a page. Look at the page whenever layout, tables, figures, stamps, or handwriting matter: extracted text loses columns and order.
2. **Plan.** Find the exact page numbers, rectangles, field names, or run indexes with a listing call before you change anything.
3. **Change.** Write to a new file with `output`. Use `in_place: true` only when the user asked to change that file. Try risky changes with `dry_run: true` first.
4. **Look.** Render every page you changed (use `pages`, e.g. `"1-4"` or `"1,3,6"`, up to 8 pages per `pdf_render` call). Check that nothing overlaps, is cut off, or uses the wrong font, and that the page count is right.
5. **Fix** what you see and render again. Then call `showFile` to open the finished PDF beside the chat (especially helpful in Quick chats tucked under `~/.cowork/chats/`), and name the file and anything you could not do.

Pages count from 1. Rectangles are `[left, top, right, bottom]` in points (72 per inch) from the top left corner of the page.

[references/operations.md](references/operations.md) has an example of every operation, recipes, and what to do when something fails. Read it before you build a form, change single runs of text, add links, bookmarks, layers, or attachments, work with passwords, or compare two files.

## Read and search

```text
pdf_text {"file": "report.pdf", "pages": "1-5"}
pdf_text {"file": "scan.pdf", "pages": "1-3", "ocr": "auto"}
pdf_render {"file": "report.pdf", "page": 2}
pdf_render {"file": "report.pdf", "pages": "1-2"}
pdf_find {"file": "report.pdf", "query": "renewal date"}
pdf_document {"file": "report.pdf", "op": "outline"}
```

- A page without text is a scan. Read it with `"ocr"`, and check names and numbers against the rendered page, because OCR makes mistakes.
- For a long file, search first and then read the pages that match. Say which pages you used.
- Give page numbers when you quote or summarize.

## Pages

```text
pdf_pages {"file": "report.pdf", "op": "insert_file", "path": "appendix.pdf", "before": 13, "output": "report-full.pdf"}
pdf_pages {"file": "report.pdf", "op": "delete", "pages": "4-6", "output": "report-short.pdf"}
pdf_pages {"file": "report.pdf", "op": "rotate", "pages": "2", "degrees": 90, "output": "report-turned.pdf"}
pdf_pages {"file": "report.pdf", "op": "number", "position": "bottom", "output": "report-numbered.pdf"}
```

- To merge files, start from the first one and insert the others. `before` is the page the new pages go in front of; one more than the last page puts them at the end.
- To split a file, delete the pages that do not belong and write each part to its own `output`.

## Comments and signatures

```text
pdf_annotations {"file": "draft.pdf", "op": "highlight", "query": "subject to approval", "color": "yellow", "output": "draft-marked.pdf"}
pdf_annotations {"file": "draft.pdf", "op": "add", "marks": [{"kind": "note", "page": 1, "at": [540, 90], "text": "Check this total."}], "output": "draft-notes.pdf"}
```

- Sign only when the user asks, with the name they give.

## Forms

```text
pdf_forms {"file": "form.pdf", "op": "list"}
pdf_forms {"file": "form.pdf", "op": "fill", "values": {"Full name": "Ada Example", "Agree": true}, "output": "form-filled.pdf"}
pdf_forms {"file": "form-filled.pdf", "op": "flatten", "output": "form-final.pdf"}
```

- To make a new form, start from the finished one in the `templates` folder of this skill. Its script works out the place of every field. [references/templates.md](references/templates.md) has the steps, a whole example, and what makes a form easy to fill in.
- `add` takes one `field`, or many at once in `fields` or in a `json_file`.
- For the same form for many people, a form from a list of questions, invoices into a workbook, two versions compared, or certificates, start from the scripts in [references/scripting.md](references/scripting.md).
- List the fields first and use their exact names and choices. Leave a field empty and tell the user when you do not know its value.
- Flatten only when the user wants a final copy, since the fields can no longer be changed.

## Text and pictures

```text
pdf_content {"file": "offer.pdf", "op": "replace", "query": "2025", "with": "2026", "output": "offer-2026.pdf"}
pdf_content {"file": "offer.pdf", "op": "text_runs", "page": 1}
pdf_content {"file": "offer.pdf", "op": "stamp", "text": "DRAFT", "position": "center", "font_size": 72, "color": "red", "opacity": 0.2, "rotate": 45, "output": "offer-draft.pdf"}
```

- A PDF does not reflow. Keep replacement text about as long as the original. For larger changes, edit the Word, Excel, or PowerPoint file and convert it again.
- `replace` reports the matches it refused. Handle those one by one or tell the user.

## Redaction

```text
pdf_redact {"file": "contract.pdf", "op": "preview", "pattern": "email"}
pdf_redact {"file": "contract.pdf", "op": "apply", "query": "Ada Example", "output": "contract-redacted.pdf"}
```

- Drawing a black box does not remove anything. Always use `pdf_redact`.
- Afterwards search the new file for the same text, and render the pages: text inside pictures or scans has to be redacted by area.

## Make a PDF

```text
office_to_pdf {"file": "report.docx", "output": "report.pdf"}
office_to_pdf {"file": "deck.pptx", "output": "deck-summary.pdf", "pages": "1-3,8"}
```

- To write a new PDF, first make a document with the `documents` skill, a deck with `presentations`, or a workbook with `spreadsheets`. Each has finished templates to start from. Then convert it with `office_to_pdf`. Keep both files so that the user can edit the source.
- If `html_to_pdf` is in your tool list, you can also use it for reports with a rich layout, or for an HTML page that you already previewed. It takes `html`, `path`, or `previewId`. Otherwise, make an Office file and use `office_to_pdf`.
- Read the notes in the answer. They say what the PDF leaves out.
- Render the PDF itself with `pdf_render` before you deliver it, compare its page count with the source, and call `showFile` to present the finished file.
