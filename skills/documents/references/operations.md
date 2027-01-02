# Word operations

Every block, format, and operation of `doc_create` and `doc_edit`, with an example. The examples in `json` go into `operations`. Their ids are made up: take real ones from `doc_read`. If an operation or field here is not in the input of your tool, this version of the app does not have it: say so, or find another way that is listed here.

Contents: [Ids and places](#ids-and-places) · [Blocks](#blocks) · [Formats](#formats) · [Text](#text) · [Styles and lists](#styles-and-lists) · [Tables](#tables) · [Pictures](#pictures) · [Notes, links, and equations](#notes-links-and-equations) · [Pages](#pages) · [Headers and footers](#headers-and-footers) · [Review](#review) · [Forms and restrictions](#forms-and-restrictions) · [Recipes](#recipes) · [When something fails](#when-something-fails)

## Ids and places

- `doc_read` shows a block as `12 [3C1F0A21] <Heading 2> Key findings`. `3C1F0A21` is its id. The number in front changes when blocks come and go. The id stays.
- A table's id starts with `t`. Its rows and columns count from 1.
- A picture's id is the block's id, `#`, and a number: `7E9A1C05#1`.
- Paragraphs inside of table cells, headers, footers, and notes have ids too. `"formatting": true` shows those in cells. The ids of headers and footers stand in the list of sections.
- New content goes `after` or `before` a block, or `"at": "start"` or `"end"`.
- `to` covers all blocks from `block` through `to`.
- `start`, `end`, and `offset` count characters from 0. Prefer `find`: it needs no counting.
- Lengths are points: 72 are an inch, 28.35 a centimeter. Colors are `RRGGBB` without `#`, or `none`.

## Blocks

`doc_create` takes `blocks` for a whole document, `doc_edit` for `insert` and `replace`. `markdown` is shorter for headings, text, lists, tables, quotes, code, pictures, links, and notes.

```json
{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 2, "text": "Method"}]}
{"op": "insert", "at": "end", "blocks": [{"type": "paragraph", "runs": [{"text": "We asked "}, {"text": "1,200 people", "bold": true}, {"text": " in May."}], "paragraph_format": {"space_after": 12}}]}
{"op": "insert", "at": "end", "blocks": [{"type": "list", "ordered": true, "start": 1, "items": ["Plan", {"text": "Ask the team", "level": 1}, {"runs": [{"text": "Build", "bold": true}, {"text": " the first version"}]}]}]}
{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["Phase", "Owner", "Weeks"], ["Design", "Ada", 3], [{"text": "Build and test", "column_span": 2, "fill": "FFF4D6"}, 6]], "header": true, "widths": [3, 2, 1], "column_align": ["left", "left", "right"], "caption": "Table 1. Phases"}]}
{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["Option A", "Option B"], ["Live in May", "Live in July"]], "banded": false, "keep_together": true}]}
{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["Name", ""], ["Notes", ""]], "header": false, "heights": [24, 0], "widths": [1, 3]}]}
{"op": "insert", "at": "end", "blocks": [{"type": "image", "path": "chart.png", "width": 300, "align": "center", "alt": "Sales by region", "caption": "Figure 1. Sales by region"}]}
{"op": "insert", "at": "end", "blocks": [{"type": "callout", "title": "Decision needed", "text": "Approve the budget by Friday."}]}
{"op": "insert", "at": "end", "blocks": [{"type": "quote", "text": "It saved us a week."}, {"type": "code", "language": "python", "text": "print('hello')\nprint('again')"}, {"type": "divider"}, {"type": "page_break"}]}
{"op": "insert", "at": "end", "blocks": [{"type": "section_break", "begins": "next_page", "page": {"orientation": "landscape", "columns": 1}}, {"type": "paragraph", "text": "This page is wide."}]}
{"op": "insert", "at": "start", "blocks": [{"type": "table_of_contents", "title": "Contents", "levels": 2}]}
{"op": "insert", "after": "3C1F0A21", "markdown": "### Sources\n\nSee the [survey](https://example.com/survey) and our notes.[^1]\n\n- One\n- Two\n\n[^1]: Asked in May 2026."}
```

- A cell is a text, a number, `null` for an empty one, or an object with `text` or `runs`, `fill`, `align`, `vertical_align`, `border`, `padding`, `text_format`, `column_span`, and `row_span`. Leave the cells out that a wide or tall cell covers.
- Columns that hold only numbers are aligned right by themselves. `widths` are relative: `[3, 1]` makes the first three times as wide.
- `"banded": false` leaves out the gray rows, and `"keep_together": true` keeps a table on one page. `heights` has an exact height in points for each row. Text that is higher is cut off, and 0 lets the text decide.
- A `section_break` ends the section before it. Its `page` is for the pages after it.
- A picture is never larger than the text area. Give only `width` or `height`, and the other follows.
- In `code`, `\n` starts a new line. Anywhere else, a new paragraph is a new block.

## Formats

`text_format` has: `bold`, `italic`, `underline`, `strike`, `superscript`, `subscript`, `small_caps`, `all_caps`, `code`, `color`, `highlight` (a name such as `yellow`), `font`, `size`, `link`, `link_title`, `style`, and `clear` (takes other direct formatting away first).

`paragraph_format` has: `style`, `align` (`left`, `center`, `right`, `justify`), `space_before`, `space_after`, `line_spacing` (a multiple, such as 1.15), `indent_left`, `indent_right`, `first_line` (negative for a hanging indent), `keep_with_next`, `keep_together`, `page_break_before`, `right_to_left`, `shading`, `border`, `tabs`, and `clear`.

`border` has: `sides` (`top`, `bottom`, `left`, `right`, and for tables `inside_h` and `inside_v`), `style` (`single`, `double`, `dashed`, `dotted`, `thick`, `none`), `color`, and `width`.

```json
{"op": "format_text", "block": "3C1F0A21", "find": "12%", "text_format": {"bold": true, "color": "1F5F8B", "highlight": "yellow"}}
{"op": "format_text", "block": "3C1F0A21", "start": 0, "end": 6, "text_format": {"font": "Georgia", "size": 14, "small_caps": true}}
{"op": "format_text", "block": "3C1F0A21", "to": "3C1F0A23", "text_format": {"clear": true}}
{"op": "format_paragraph", "block": "3C1F0A21", "paragraph_format": {"align": "justify", "first_line": 18, "line_spacing": 1.15, "space_after": 8}}
{"op": "format_paragraph", "block": "3C1F0A21", "paragraph_format": {"shading": "F2F2F2", "border": {"sides": ["left"], "style": "thick", "color": "1F5F8B", "width": 3}, "indent_left": 12}}
{"op": "format_paragraph", "block": "3C1F0A21", "paragraph_format": {"tabs": [{"position": 234, "align": "center"}, {"position": 468, "align": "right", "leader": "dot"}]}}
```

Fields that you leave out stay as they are. `true` and `false` both count: `"bold": false` takes bold away.

## Text

```json
{"op": "set_text", "block": "3C1F0A21", "text": "Demand grew 14% last year."}
{"op": "set_text", "block": "3C1F0A21", "runs": [{"text": "Demand grew "}, {"text": "14%", "bold": true}]}
{"op": "replace_text", "find": "Acme", "replace": "Zenith", "match_case": true, "whole_word": true}
{"op": "replace_text", "find": "(\\d+) percent", "replace": "$1%", "regex": true, "block": "3C1F0A21", "expect": 1}
{"op": "insert_text", "block": "3C1F0A21", "offset": 0, "text": "Note: ", "text_format": {"bold": true}}
{"op": "delete_text", "block": "3C1F0A21", "start": 0, "end": 7}
{"op": "replace", "block": "3C1F0A22", "to": "3C1F0A23", "markdown": "One paragraph in place of two."}
{"op": "move", "block": "3C1F0A21", "after": "3C1F0A23"}
{"op": "delete", "block": "3C1F0A22", "to": "3C1F0A23"}
{"op": "split_block", "block": "3C1F0A21", "offset": 6}
{"op": "join_blocks", "block": "3C1F0A21"}
```

- `set_text` compares the old and the new text and keeps the formatting of the words that stay, and pictures and notes too. Prefer it to deleting and inserting. With tracked changes, only the words that differ are marked.
- `replace_text` also looks in tables, headers, footers, notes, and text boxes, unless you give `block`. It finds text across changes of formatting. Without `match_case` it finds all capitalizations.
- To delete text, use `"replace": ""`.
- A tab is `\t`, and `\n` in `text` starts a new line in the same paragraph.

## Styles and lists

```json
{"op": "format_paragraph", "block": "3C1F0A21", "paragraph_format": {"style": "Heading 2"}}
{"op": "define_style", "name": "Heading 1", "text_format": {"font": "Georgia", "size": 20, "color": "7A2E1D"}, "paragraph_format": {"space_before": 24, "space_after": 8, "keep_with_next": true}}
{"op": "define_style", "name": "Key figure", "based_on": "Normal", "next": "Normal", "text_format": {"size": 28, "bold": true}}
{"op": "set_list", "block": "3C1F0A21", "to": "3C1F0A23", "kind": "bullet"}
{"op": "set_list", "block": "3C1F0A21", "to": "3C1F0A23", "kind": "number", "start": 1}
{"op": "set_list", "block": "3C1F0A21", "kind": "none"}
```

- `define_style` changes a style that is there, or makes a new one. Everything that uses the style changes with it. Define a new style before you use it.
- Styles that Word knows, such as `Title`, `Subtitle`, `Heading 1` to `Heading 6`, `Quote`, and `Caption`, are added when they are missing.
- Change the font of the whole document with `define_style` for `Normal` and for the headings.

## Tables

```json
{"op": "set_cells", "table": "t5D20B7E4", "cells": [{"row": 2, "column": 2, "text": "15%"}, {"row": 3, "column": 2, "runs": [{"text": "9%", "bold": true}]}]}
{"op": "insert_rows", "table": "t5D20B7E4", "after_row": 2, "rows": [["East", "11%"], ["West", "7%"]]}
{"op": "insert_rows", "table": "t5D20B7E4", "after_row": 3, "count": 2}
{"op": "delete_rows", "table": "t5D20B7E4", "row": 2, "count": 1}
{"op": "insert_columns", "table": "t5D20B7E4", "after_column": 2, "columns": [["Share", "40%", "60%"]]}
{"op": "delete_columns", "table": "t5D20B7E4", "column": 2}
{"op": "format_table", "table": "t5D20B7E4", "style": "Table Grid", "widths": [3, 1], "align": "center", "header": true, "banded": false, "padding": [3, 6, 3, 6]}
{"op": "format_table", "table": "t5D20B7E4", "border": {"sides": ["top", "bottom", "inside_h"], "style": "single", "color": "BFBFBF", "width": 0.5}}
{"op": "format_rows", "table": "t5D20B7E4", "row": 1, "row_count": 1, "height": 28}
{"op": "format_rows", "table": "t5D20B7E4", "keep_together": true}
{"op": "format_cells", "table": "t5D20B7E4", "row": 1, "cell_format": {"fill": "1F3864", "vertical_align": "center", "text_format": {"bold": true, "color": "FFFFFF"}}}
{"op": "format_cells", "table": "t5D20B7E4", "column": 2, "cell_format": {"align": "right", "padding": 6}}
{"op": "merge_cells", "table": "t5D20B7E4", "row": 2, "column": 1, "row_count": 1, "column_count": 2}
```

- `format_cells` and `format_rows` cover the whole table unless you give `row` or `column`. One `row` alone is that whole row, one `column` that whole column.
- `height` is the least height of a row. With `"exact": true` the row stays that high and longer text is cut off. `"height": 0` lets the text decide again.
- `padding` is the room between the sides of a cell and its text: one number, or `[top, right, bottom, left]`.
- `unmerge_cells` takes the `row` and `column` of a merged cell.
- To put a list, a picture, or a table into a cell, read the table with `"formatting": true`, take the id of the paragraph in that cell, and `insert` after it.

## Pictures

```json
{"op": "insert", "after": "3C1F0A21", "blocks": [{"type": "image", "path": "chart.png", "width": 360, "alt": "Sales by region"}]}
{"op": "format_image", "image": "7E9A1C05#1", "width": 300, "alt": "Sales by region in 2026"}
{"op": "format_image", "image": "7E9A1C05#1", "path": "chart.png"}
{"op": "delete_image", "image": "7E9A1C05#1"}
```

- A new `path` keeps the place and the size of the old picture. Give `width` too when the new one has other proportions.
- Pictures can be PNG, JPEG, GIF, BMP, TIFF, WebP, or SVG.
- A chart that stays editable is not possible here. Make the chart in a workbook, draw it with `sheet_render`, and put the picture in, or tell the user where the workbook is.

## Notes, links, and equations

```json
{"op": "add_footnote", "block": "3C1F0A21", "find": "Demand", "text": "Units shipped, all regions."}
{"op": "add_endnote", "block": "3C1F0A21", "text": "Annual survey, 2026."}
{"op": "add_bookmark", "block": "3C1F0A22", "name": "Results"}
{"op": "format_text", "block": "3C1F0A21", "find": "last year", "text_format": {"link": "https://example.com/2025", "link_title": "The report for 2025"}}
{"op": "insert", "at": "end", "blocks": [{"type": "paragraph", "runs": [{"text": "The area is "}, {"equation": "A = \\pi r^2"}, {"text": "."}]}]}
{"op": "insert", "at": "end", "equations": true, "markdown": "The mean is $\\bar{x} = \\frac{1}{n}\\sum_{i=1}^{n} x_i$."}
```

- The mark of a note goes after the text in `find`, or at the end of the block. Notes are numbered by themselves. To change one, `doc_read` shows its text with an id for `set_text`.
- A bookmark is a name for a place. Link to it with `"link": "#Results"`. Names have letters, digits, and `_`, and no spaces. `{"op": "delete_bookmark", "name": "Results"}` takes the name away and leaves the text.
- `"link": "none"` takes a link away.
- Equations are LaTeX. With `"equations": true`, text between dollar signs is an equation, so write `\$` for a real dollar sign.

## Pages

```json
{"op": "page_setup", "page": {"size": "a4", "margin_top": 72, "margin_bottom": 72, "margin_left": 64, "margin_right": 64}}
{"op": "page_setup", "section": 1, "page": {"orientation": "landscape"}}
{"op": "page_setup", "page": {"columns": 2, "column_gap": 24}}
{"op": "page_setup", "page": {"header_distance": 30, "footer_distance": 30, "first_page_number": 1}}
{"op": "set_properties", "title": "Market brief", "author": "Research team", "subject": "Demand", "keywords": "market, demand"}
```

- `size` is `letter`, `legal`, `tabloid`, `a3`, `a4`, or `a5`. For other paper give `width` and `height`.
- Without `section`, all sections change. `doc_read` numbers them.
- After edits, `{"op": "update_table_of_contents"}` refreshes the contents. Put it last. Without a table of contents it fails, so insert the block first.
- To make only some pages wide, put a `section_break` before them and another after them, each with its own `orientation`.

## Headers and footers

```json
{"op": "set_header", "content": {"left": "Market brief", "right": "Confidential"}}
{"op": "set_footer", "content": {"center": "Page {PAGE} of {NUMPAGES}"}}
{"op": "set_header", "pages": "first", "content": {"center": "Draft for review"}}
{"op": "set_footer", "pages": "first"}
```

- `pages` is `default`, `first`, or `even`. Without `content`, those pages have no header or footer.
- The header of a section follows that of the section before it until you set one with `section`.
- To put a picture or a table into a header, set its text first, read the document, take the id of the header's paragraph from the list of sections, and `insert` the block after it.

## Review

```json
{"op": "add_comment", "block": "3C1F0A21", "find": "12%", "text": "Which source is this from?"}
{"op": "reply_comment", "comment": "0", "text": "The annual survey."}
{"op": "resolve_comment", "comment": "0", "resolved": true}
{"op": "delete_comment", "comment": "0"}
{"op": "accept_changes"}
{"op": "reject_changes", "author": "Ada Example"}
```

- `"track_changes": true` beside `operations` records every edit for somebody to accept. `author` names who made them.
- Some settings cannot be tracked, such as styles, page setup, and table columns. The answer says so. Tell the user.
- `changes` in `accept_changes` and `reject_changes` takes ids from `doc_read` with `"changes": true`.
- Work through comments one by one: change the text, answer with `reply_comment`, and leave it to the author to resolve it, unless the user asked you to.

## Forms and restrictions

```json
{"op": "restrict_editing", "edit": "tracked_changes"}
{"op": "restrict_editing", "edit": "none", "formatting": true}
{"op": "stop_restricting"}
```

- `doc_read` lists the fields of a form with a name or a number. Fill one in with `{"op": "fill_in", "field": "Name", "value": "Ada Example"}`. A checkbox takes `true` or `false`, and a list one of its choices.
- The user has to approve each new or removed restriction in the app. When they say no, leave the document as it is.
- `edit` says what people can still do: `read_only`, `comments`, `tracked_changes`, `forms`, or `none` (everything).
- In a restricted document only the changes that the author allows work. A password or an exception is for the user to give in the app. Never ask for a password in the chat.

## Recipes

**Letterhead.** `doc_create` with `"header": {"left": "Company"}`. Read the file, then `insert` the logo after the paragraph of the header, and look at the page.

**Fill in a template.** Read it, and `replace_text` each placeholder with `"expect": 1`, so that a missing one is an error. For a table with a changing number of rows, `insert_rows` after the sample row and `delete_rows` the sample. Search for `[`, `{{`, and `XX` at the end.

**Same look as another document.** Read that one with `"formatting": true`. Copy it, `delete` its blocks, and `insert` the new text, so that styles, margins, headers, and footers stay.

**Contract with redlines.** `"track_changes": true`, `replace_text` or `set_text` with small differences, and a comment with the reason for each change. Then `doc_render` with `"changes": true`.

**A long report from data.** Let a script write the blocks to a file, and pass it as `json_file`. [scripting.md](scripting.md) has whole examples.

**A page that runs over.** Cut words first. Then reduce `space_after` in the styles, then the margins. Do not go below 10 points for text.

## When something fails

| The answer says | Do this |
| --- | --- |
| `operations[2] (set_text): ...` | The third operation failed, and nothing was saved. Correct it and send all operations again. |
| No block with this id | Read the document again. Ids come from `doc_read`, not from the numbers in front. |
| `"..." is not in block` | The text differs: quotation marks, a hyphen, or a space that does not break. Read the block and copy the text. |
| `expect` does not match | Look where the matches are, and narrow them with `block`, `match_case`, or `whole_word`. |
| The file exists already | Pick another `output`. |
| `additional property ... is not allowed` | The field has another name. The error lists the right ones. |
| The author allows only some changes | The document is restricted. Tell the user what you cannot change. |
| The page looks different than in Word | A font is missing on this computer. The answer names it. Say so, and do not change the font. |
