---
name: documents
description: Use when a Word document (.docx, .docm) is the input or the result, or when a .doc, .rtf, or .odt file has to be read, changed, or made into a .docx or PDF. Read, summarize, or review a document; write a report, memo, letter, proposal, resume, or contract; edit text, headings, lists, tables, pictures, headers, footers, or page setup; add comments; make, accept, or reject tracked changes.
---

# Word documents

The built-in `doc_*` tools are enough for everything here, and they work on every computer. A Python library such as python-docx is fine too when it is installed and a script is the better way, for example to fill in a hundred letters. You can also use both on the same file. When you write such a script:

- Use what is there. Check with an import before you plan around it, and do not install anything unless the user agrees. Without it, use the built-in tools.
- python-docx leaves out text that tracked changes inserted when it reads a paragraph, and setting the text of a paragraph loses its formatting. Change existing documents with `doc_edit`.
- End with the built-in tools in any case: they check and draw the file as the user will see it.

If the `doc_*` tools are not in your tool list, search for them first. Some tools stay hidden until you look for them.

## Workflow

1. **Read.** Start with `doc_read`. It gives the outline, sections, headers, footers, and styles, and all blocks if the document is short. Then read the parts you need.
2. **Look.** Call `doc_render` before you change a document whose layout matters, so that you know what it looked like.
3. **Edit or create.** Put related edits in one `doc_edit` call. If one operation fails, nothing is saved, and the error says which one and why.
4. **Look again.** Render every page you made or changed. Look for headings alone at the bottom of a page, tables with squeezed columns, text that is cut off, empty pages, and inconsistent spacing.
5. **Fix** what you see and render again. Then name the file you made and anything you could not do.

Write to a new file with `output`. Use `in_place: true` only when the user asked to change that file.

## Read

```text
doc_read {"file": "report.docx"}
doc_read {"file": "report.docx", "block": "Key findings"}
doc_read {"file": "report.docx", "pages": "1-2", "formatting": true}
doc_read {"file": "report.docx", "start": 1, "count": 5, "comments": true, "changes": true}
doc_render {"file": "report.docx", "pages": "1-2"}
```

- `doc_read`, `doc_render`, and `office_to_pdf` also open .doc, .rtf, and .odt files. `doc_edit` changes them too, but always into a new file: pass `output` with a name that ends in .docx, and tell the user that the original is unchanged. Pass on the notes about what the new file leaves out. When `doc_read` says that a .doc has macros, an `output` that ends in .docm keeps them and .docx leaves them out. Keep them unless the user wants a file without macros.
- Each line starts with the block's number and its id in brackets. Edits take the id, not the number. Ids stay the same after edits, so you do not have to read again to go on.
- Table lines are `r1 | cell | cell`. The table's id starts with `t`. Rows and columns count from 1.
- A picture is shown as `[picture 7E9A1C05#1, ...]`. That is its id.
- The text reads as if tracked changes were accepted. Pass `changes` to see them, and `"changes": true` in `doc_render` to see them in color.

## Start from a template

For a new document, look first whether one of the finished documents in the `templates` folder of this skill fits:

| Template | For |
| --- | --- |
| `report` | Findings or results: summary with key figures, sections, table, bars, sources |
| `memo` | One decision on one page |
| `proposal` | An offer: cover, approach, results, price, terms, lines to sign on |

Each comes as a finished `.docx`, the script that builds it, and a file with its texts and numbers. You write your own version of that file, run the script, and get the input of `doc_create`:

```bash
python3 "SKILL/templates/report.py" --content vans.content.json --output vans.json
```

`SKILL` stands for the skill directory. Then call `doc_create` with `"json_file": "vans.json"`. Without Python, or when your tool has no `json_file`, edit a copy of the finished document. [references/templates.md](references/templates.md) has the steps, every field, and a whole example from the request to the finished document.

For anything longer than a page that fits no template, read [references/design.md](references/design.md) first: the order of parts for each kind of document, sizes and distances, and ready blocks to copy, such as key figures, a table with a total, bars, or lines to sign on.

A document or template of the user's company comes before any of these.

## Create

Use Markdown for ordinary documents and blocks when you need callouts, merged cells, cell colors, picture sizes, or sections.

```text
doc_create {"output": "brief.docx", "look": "modern", "author": "Research team", "date": "14 January 2026", "markdown": "# Market brief\n\nDemand grew **12%** last year.\n\n## Outlook\n\n- Prices level off\n- Supply stays tight\n\n| Region | Growth |\n|---|---:|\n| North | 14% |\n| South | 9% |"}
doc_create {"output": "plan.docx", "look": "editorial", "title": "Launch plan", "subtitle": "Spring release", "cover": true, "table_of_contents": true, "header": {"left": "Launch plan"}, "footer": {"right": "Page {PAGE} of {NUMPAGES}"}, "blocks": [{"type": "heading", "level": 1, "text": "Goals"}, {"type": "paragraph", "runs": [{"text": "Ship by "}, {"text": "1 May", "bold": true}, {"text": "."}]}, {"type": "callout", "title": "Decision needed", "text": "Approve the budget by Friday."}, {"type": "table", "rows": [["Phase", "Owner", "Weeks"], ["Design", "Ada", 3], [{"text": "Build", "fill": "FFF4D6"}, "Grace", 6]], "widths": [2, 1, 1], "caption": "Table 1. Phases"}, {"type": "list", "ordered": true, "items": ["Draft", {"text": "Review", "level": 1}, "Publish"]}]}
```

| Look | Good for |
| --- | --- |
| `modern` | Reports, briefs, and most business documents |
| `classic` | Contracts, letters, and academic writing |
| `editorial` | Proposals and longer pieces meant to be read |
| `minimal` | Memos, meeting notes, and technical documents |

Block types: `paragraph`, `heading`, `list`, `table`, `image`, `quote`, `code`, `callout`, `divider`, `page_break`, `section_break`, `table_of_contents`. `doc_edit` takes the same blocks.

## Edit

```text
doc_edit {"file": "report.docx", "output": "report-v2.docx", "operations": [{"op": "replace_text", "find": "2025", "replace": "2026"}, {"op": "set_text", "block": "3C1F0A21", "text": "Demand grew 14% last year."}]}
```

The examples below go into `operations`. Ids are made up.

### Text and blocks

```json
{"op": "set_text", "block": "3C1F0A21", "text": "Demand grew 14% last year."}
{"op": "set_text", "block": "3C1F0A21", "runs": [{"text": "Demand grew "}, {"text": "14%", "bold": true, "color": "1F5F8B"}]}
{"op": "replace_text", "find": "Acme", "replace": "Zenith", "match_case": true, "whole_word": true}
{"op": "replace_text", "find": "(\\d+) percent", "replace": "$1%", "regex": true, "expect": 1}
{"op": "insert", "after": "3C1F0A21", "markdown": "## Risks\n\nSupply could tighten."}
{"op": "insert", "at": "end", "blocks": [{"type": "page_break"}, {"type": "heading", "level": 1, "text": "Appendix"}]}
{"op": "replace", "block": "3C1F0A21", "blocks": [{"type": "quote", "text": "Growth has slowed."}]}
{"op": "move", "block": "3C1F0A21", "to": "3C1F0A22", "after": "3C1F0A23"}
{"op": "delete", "block": "3C1F0A22", "to": "3C1F0A23"}
{"op": "split_block", "block": "3C1F0A21", "offset": 6}
{"op": "join_blocks", "block": "3C1F0A21"}
{"op": "insert_text", "block": "3C1F0A21", "offset": 0, "text": "Note: ", "text_format": {"bold": true}}
{"op": "delete_text", "block": "3C1F0A21", "start": 0, "end": 7}
```

- `set_text` keeps the formatting of the words that stay, and keeps pictures and notes. Prefer it to deleting and inserting.
- `to` makes an operation cover every block from `block` through `to`.
- Check the count that `replace_text` reports, or pass `expect`.

### Formatting, styles, and lists

```json
{"op": "format_paragraph", "block": "3C1F0A21", "paragraph_format": {"style": "Heading 2"}}
{"op": "format_paragraph", "block": "3C1F0A21", "to": "3C1F0A23", "paragraph_format": {"align": "justify", "space_after": 8, "line_spacing": 1.15}}
{"op": "format_text", "block": "3C1F0A21", "find": "Demand", "text_format": {"bold": true, "highlight": "yellow"}}
{"op": "define_style", "name": "Heading 1", "text_format": {"font": "Georgia", "size": 20, "color": "7A2E1D"}, "paragraph_format": {"space_before": 24}}
{"op": "set_list", "block": "3C1F0A21", "to": "3C1F0A23", "kind": "number", "start": 1}
{"op": "set_list", "block": "3C1F0A22", "kind": "bullet", "level": 1}
```

- `set_list` with only a new `level` keeps the item in its list. Pass `start` to begin a new one.
- To change the look of all headings or body text, change the style with `define_style`. Do not format paragraphs one by one.
- Use real lists and heading styles, never typed numbers, bullets, or bold text that only looks like a heading.

### Tables

```json
{"op": "insert", "after": "3C1F0A21", "blocks": [{"type": "table", "rows": [["Item", "Cost"], ["Design", "$4,000"]], "caption": "Table 2. Costs"}]}
{"op": "set_cells", "table": "t5D20B7E4", "cells": [{"row": 2, "column": 2, "text": "15%"}]}
{"op": "insert_rows", "table": "t5D20B7E4", "after_row": 2, "rows": [["East", "11%"]]}
{"op": "delete_rows", "table": "t5D20B7E4", "row": 3}
{"op": "insert_columns", "table": "t5D20B7E4", "after_column": 2, "columns": [["Share", "40%", "60%"]]}
{"op": "delete_columns", "table": "t5D20B7E4", "column": 2}
{"op": "format_table", "table": "t5D20B7E4", "widths": [3, 1], "header": true}
{"op": "format_cells", "table": "t5D20B7E4", "row": 2, "cell_format": {"fill": "EAF2F8", "text_format": {"bold": true}}}
{"op": "merge_cells", "table": "t5D20B7E4", "row": 2, "column": 1, "row_count": 1, "column_count": 2}
{"op": "unmerge_cells", "table": "t5D20B7E4", "row": 2, "column": 1}
```

### Pictures and notes

```json
{"op": "insert", "after": "3C1F0A21", "blocks": [{"type": "image", "path": "chart.png", "width": 360, "alt": "Sales by region", "caption": "Figure 1. Sales by region"}]}
{"op": "format_image", "image": "7E9A1C05#1", "width": 300, "alt": "Sales by region in 2026"}
{"op": "format_image", "image": "7E9A1C05#1", "path": "chart.png"}
{"op": "delete_image", "image": "7E9A1C05#1"}
{"op": "add_footnote", "block": "3C1F0A21", "find": "Demand", "text": "Units shipped, all regions."}
```

### Pages, headers, and contents

```json
{"op": "page_setup", "page": {"size": "a4", "margin_left": 72, "margin_right": 72}}
{"op": "insert", "after": "3C1F0A21", "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]}
{"op": "set_header", "content": {"left": "Market brief", "right": "Confidential"}}
{"op": "set_footer", "content": {"center": "Page {PAGE} of {NUMPAGES}"}}
{"op": "set_header", "pages": "first"}
{"op": "insert", "at": "start", "blocks": [{"type": "table_of_contents", "title": "Contents", "levels": 2}]}
{"op": "set_properties", "title": "Market brief", "author": "Research team"}
```

- Points are used for sizes and margins; 72 are an inch.
- A header for `first` pages without `content` leaves the first page without one.
- A table of contents is filled in for you. After later edits, refresh it with `{"op": "update_table_of_contents"}`. Tables of figures, and contents with settings that cannot be updated here, stay as they were.

### Review

```text
doc_edit {"file": "report.docx", "output": "report-reviewed.docx", "track_changes": true, "operations": [{"op": "replace_text", "find": "last year", "replace": "in 2025"}, {"op": "add_comment", "block": "3C1F0A21", "find": "12%", "text": "Which source is this from?"}]}
```

```json
{"op": "reply_comment", "comment": "0", "text": "The annual survey."}
{"op": "resolve_comment", "comment": "0"}
{"op": "delete_comment", "comment": "0"}
{"op": "accept_changes"}
{"op": "reject_changes", "author": "Ada Example"}
```

- When the user asks for a review, suggestions, or redlines, pass `track_changes: true` and make small edits, so that each one can be judged by itself. Explain reasons in comments.
- If the document already tracks changes, edits are tracked by default. Accept or reject changes only when the user asks.
- For contracts and other legal text, change only the words that must change.

## Long documents and scripts

For data from a file, the same change in many places, or anything that has to be worked out, read [references/scripting.md](references/scripting.md). It shows what the data looks like in both directions, and has tested scripts to start from: a letter for each person, a report from survey data, a template filled in with rows, a list of changes as redlines, two versions compared, and a check of a finished document.

Your tools may have more fields than the examples on this page. Look at their input, and use these when they are there:

- `json_file` in `doc_edit` and `doc_create` is the path of a JSON file with the operations or blocks. For long or repetitive changes, let a script write it and pass its path, in place of writing everything out.
- `as: "json"` in `doc_read` gives blocks, lists, and the rows of tables as data, and `save_to` puts them into a new JSON file for a script.
- `overview: true` in `doc_render` shows up to 96 pages small, 12 on a picture. Look at a long document as a whole first, then draw the pages that need a closer look.

- An error about a field or value lists the right ones. Correct the call from it, and do not try another name.

[references/operations.md](references/operations.md) has every kind of block, every format, and every operation with an example. Read it before you build a document with more than text and tables, or when an operation that you need is not on this page: row heights and cell padding, bookmarks, endnotes, equations, columns, header distances, forms, restrictions, letterheads, templates, and what to do when something fails.

## Quality

- Match the document. Reuse its styles, look at how it handles headings, tables, and captions, and do the same.
- Keep a clear order of headings and do not skip levels. A short document needs few of them.
- Write paragraphs of two to five sentences. Use a list for items that are parallel and a table for things that are compared. Do not turn everything into bullets.
- Give every table a heading row, and every picture alt text. Say in the text what the reader should see in it.
- Two fonts and one accent color are enough. Leave out decoration that carries no meaning.
- Use a cover page and table of contents only for documents of about eight pages or more, or when asked.
- Never leave placeholders such as "TBD" or invented facts, names, and numbers. Ask, or say what is missing.
- To deliver a PDF as well, use `office_to_pdf` and keep the Word file.
