# How a good document looks

Read this before you design a document of your own. The [templates](templates.md) already follow it.

Contents: [Structure](#structure) · [Page and type](#page-and-type) · [Tables and figures](#tables-and-figures) · [Recipes](#recipes) · [Check](#check-before-you-hand-it-over)

## Structure

| Kind | Order | Length |
| --- | --- | --- |
| Report | Summary with the result, findings by importance, what it means, method, sources | 3 to 15 pages |
| Memo | Decision or news, background, options, recommendation, next steps | 1 page |
| Proposal | Short version, the reader's situation, approach, results and dates, price, terms, signature | 3 to 10 pages |
| Letter | Address, date, subject, one reason for each paragraph, what you ask for, closing | 1 page |
| Minutes | Date and people, decisions, tasks with owner and date, short notes for each topic | 1 to 2 pages |
| Contract | Parties, purpose, duties of each, price, duration, liability, final terms, signature | As long as needed. Number the sections |
| Instructions | What you need, numbered steps with one action each, what can go wrong | As long as needed |
| Resume | Name and contact, jobs from the newest to the oldest with results, education, skills | 1 to 2 pages |

- The first paragraph answers what the reader wants to know. Somebody who stops there knows the result.
- A heading says what the section says: "Charging was the weak point", not "Findings 2".
- Two to five sentences in a paragraph, one idea in each. Lists are for parallel items, at most seven.
- A cover and a table of contents are for eight pages or more, for a proposal, or when the user asks.
- Write numbers with their unit, and compare them: "18% less than in 2025".

## Page and type

| Part | Good value |
| --- | --- |
| Margins | 72 points (1 inch), at least 54 |
| Body | 10.5 to 11.5 points, line spacing 1.1 to 1.2, 6 to 10 points after a paragraph |
| Title | 24 to 32 |
| Heading 1 | 16 to 20, 18 to 24 points above and 6 below |
| Heading 2 | 12.5 to 14, 12 to 16 points above and 4 below |
| Text in tables | 9.5 to 10.5 |
| Captions, notes, footer | 8.5 to 9.5 |

- The four looks (`modern`, `classic`, `editorial`, `minimal`) set all of this. Change a style with `define_style` when the user has a brand, not each paragraph.
- One font for the text, and one more at most for headings. One color besides black and gray, for headings, lines, and key figures.
- Put the page number into the footer of everything longer than one page.
- Use `space_after` for distance, and never empty paragraphs. Use `page_break` only where a new page must begin.

## Tables and figures

- A table needs a heading row, a caption, and a sentence in the text that says what to see in it.
- Align numbers right, with the same number of digits after the point. Put the unit into the heading.
- `widths` follow the content: a narrow column for dates and numbers, a wide one for text.
- `"keep_together": true` keeps a table of up to about twelve rows on one page. Longer tables may break, and their heading row repeats.
- `"banded": false` turns the gray rows off. Do it for tables with colored cells, and for tables that only place things side by side.
- `heights` sets exact heights of rows in points, for forms and labels. Text that does not fit is cut off, so use 0 for rows with running text.
- For charts, draw one with your own script and insert it as a picture of at least 200 dots per inch with `alt`, or use the bars below, which stay editable.

## Recipes

Blocks for `doc_create`, or for `insert` in `doc_edit`. Replace the texts and numbers. If your tool refuses a field, such as `banded` or `keep_together`, this version of the app does not have it: leave it out.

**Key figures.** Two to four numbers below the summary.

```json
{"type": "table", "header": false, "banded": false, "keep_together": true, "rows": [[{"text": "18%", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [10, 12, 0, 12], "text_format": {"size": 22, "bold": true, "color": "1F5F8B"}}, {"text": "7 months", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [10, 12, 0, 12], "text_format": {"size": 22, "bold": true, "color": "1F5F8B"}}, {"text": "48", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [10, 12, 0, 12], "text_format": {"size": 22, "bold": true, "color": "1F5F8B"}}], [{"text": "lower cost for each parcel", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [0, 12, 10, 12], "text_format": {"size": 9.5}}, {"text": "until the change had paid off", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [0, 12, 10, 12], "text_format": {"size": 9.5}}, {"text": "depots in the study", "fill": "EEF4F8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "padding": [0, 12, 10, 12], "text_format": {"size": 9.5}}]], "widths": [1, 1, 1], "column_align": ["left", "left", "left"]}
```

**Table with a total.** Costs, budgets, and results.

```json
{"type": "table", "rows": [[{"runs": [{"text": "Item"}]}, {"runs": [{"text": "Days"}]}, {"runs": [{"text": "Cost"}]}], [{"runs": [{"text": "Design"}]}, {"runs": [{"text": "6"}]}, {"runs": [{"text": "$4,800"}]}], [{"runs": [{"text": "Build"}]}, {"runs": [{"text": "14"}]}, {"runs": [{"text": "$11,200"}]}], [{"runs": [{"text": "Total"}], "text_format": {"bold": true}, "border": {"sides": ["top"], "style": "single", "color": "BFC7D1", "width": 1}}, {"runs": [{"text": "20"}], "text_format": {"bold": true}, "border": {"sides": ["top"], "style": "single", "color": "BFC7D1", "width": 1}}, {"runs": [{"text": "$16,000"}], "text_format": {"bold": true}, "border": {"sides": ["top"], "style": "single", "color": "BFC7D1", "width": 1}}]], "widths": [3, 1, 1.4], "column_align": ["left", "right", "right"], "keep_together": true, "caption": "Table 1. Cost by phase"}
```

**Options side by side.** A decision between two or three ways. The recommended column has a color.

```json
{"type": "table", "banded": false, "keep_together": true, "widths": [1.4, 1, 1], "caption": "Table 2. The two options", "rows": [["", "Repair", "Replace"], ["Cost in three years", "$210,000", {"text": "$180,000", "fill": "EEF4F8", "text_format": {"bold": true}}], ["Ready by", "March", {"text": "May", "fill": "EEF4F8", "text_format": {"bold": true}}], ["Risk", "High", {"text": "Low", "fill": "EEF4F8", "text_format": {"bold": true}}]]}
```

**Bars.** A small comparison. Word draws it from cells, so that the numbers can still be changed.

```json
{"type": "table", "header": false, "banded": false, "keep_together": true, "rows": [[{"text": "Too little power", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center"}, {"text": "", "fill": "1F5F8B", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "column_span": 20}, {"text": "17", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center", "column_span": 6}], [{"text": "", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "column_span": 27, "padding": 0, "text_format": {"size": 3}}], [{"text": "Broken charger", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center"}, {"text": "", "fill": "1F5F8B", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "column_span": 9}, {"text": "8", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center", "column_span": 17}], [{"text": "", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "column_span": 27, "padding": 0, "text_format": {"size": 3}}], [{"text": "Wrong plan", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center"}, {"text": "", "fill": "1F5F8B", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "column_span": 7}, {"text": "6", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "vertical_align": "center", "column_span": 19}]], "widths": [14, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], "caption": "Figure 1. Main cause of trouble, number of depots"}
```

**Box for the one thing to remember.** At most one on a page.

```json
{"type": "callout", "title": "Decision needed", "text": "Approve the budget of $16,000 by Friday, 12 March."}
```

**Lines to sign on.** The end of a contract or an offer.

```json
{"type": "table", "header": false, "banded": false, "keep_together": true, "rows": [[{"text": "For Example Studio", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "text_format": {"bold": true}}, {"text": "", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}}, {"text": "For the customer", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "text_format": {"bold": true}}], [{"text": "", "border": {"sides": ["bottom"], "style": "single", "color": "404040", "width": 0.75}, "padding": [30, 0, 2, 0]}, {"text": "", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}}, {"text": "", "border": {"sides": ["bottom"], "style": "single", "color": "404040", "width": 0.75}, "padding": [30, 0, 2, 0]}], [{"text": "Ada Example, date", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "text_format": {"size": 9}}, {"text": "", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}}, {"text": "Name, date", "border": {"sides": ["top", "bottom", "left", "right"], "style": "none"}, "text_format": {"size": 9}}]], "widths": [10, 1, 10]}
```

## Check before you hand it over

1. Look at every page with `doc_render`. No heading alone at the bottom, no single line at the top, no empty page, no table with squeezed columns.
2. The headings alone, in the outline of `doc_read`, tell the story.
3. Each number agrees with its source, and with the same number in the summary, the tables, and the text.
4. Names, dates, and references such as "Table 2" are right.
5. Nothing is left from a template, and no "TBD".
6. Fonts, bullets, and distances are the same everywhere.
7. Title and author are set in the properties with `set_properties`.
