# How a good workbook looks

Read this before you design a workbook of your own. The [templates](templates.md) already follow it.

Contents: [Which sheets](#which-sheets) · [Places and sizes](#places-and-sizes) · [Number formats](#number-formats) · [Colors](#colors) · [Formulas that last](#formulas-that-last) · [Recipes](#recipes) · [Check](#check-before-you-hand-it-over)

## Which sheets

| Kind | Sheets, in this order |
| --- | --- |
| List or tracker | One sheet with a table. A second one with totals when somebody asks for them |
| Budget | Summary, plan, spending |
| Model or forecast | Summary with checks, inputs with sources, one sheet for each calculation or scenario |
| Dashboard | Dashboard, pivot tables, data |
| Comparison of offers | Result with weights, scores, details of each offer |
| Schedule | One row for each task with start, days, owner, and status. Dates as columns only for a chart of bars |

- Inputs, calculations, and results stand apart. A reader sees at once which cells to change.
- Data has one row for each thing and one column for each property, without empty rows, totals, or merged cells inside. Totals go to another sheet.
- The first sheet answers the question of the user, with the most important number at the top left.
- Name sheets by what they hold: `Summary`, `Plan`, not `Sheet1`.

## Places and sizes

| Part | Good value |
| --- | --- |
| Title | A1, 14 to 16, bold, with a quiet line below it that gives the unit and the date |
| Body | 10 or 11, one font in the whole workbook |
| Key figure | 18 to 20, bold, with its label in 9 above |
| Width of a column | Text 20 to 35, numbers 11 to 14, dates 11. In letters of the font |
| Height of a row | 19 to 21 points for tables that are read, 15 for long data |
| Charts | Beside or below the table, aligned with its first row. 400 to 560 points wide, 220 to 300 high. Equal size for neighbors |

- Turn gridlines off on sheets that are read, and leave them on for data.
- Freeze the header row and the column with the names when a sheet is longer than a screen.
- Thin gray lines between rows are enough. No boxes around each cell.
- Set up printing with `page_setup`: landscape, one page wide, header row repeated.

## Number formats

| For | Format | Shows |
| --- | --- | --- |
| Money, whole | `#,##0;[Red]-#,##0;"-"` | 1,250, -80 in red, - for zero |
| Money, exact | `#,##0.00` | 1,250.00 |
| Thousands | `#,##0,"k"` | 1,250,000 as 1,250k |
| Millions | `0.0,,"M"` | 1,250,000 as 1.3M |
| Share | `0%` or `0.0%` | 0.153 as 15% or 15.3% |
| Change | `+0.0%;-0.0%;0.0%` | +4.2% |
| Multiple | `0.0"x"` | 2.5x |
| Date | `yyyy-mm-dd`, or `d mmm yyyy` | 2027-03-09 |
| Month in a header | `mmm yy` | Mar 27 |
| Year | `0` | 2027, never 2,027 |
| Phone, zip code, id | `@`, stored as text | 00123 |

One format for a whole column or row. Put the currency into the header or the line below the title, and not into every cell.

## Colors

| Meaning | Look |
| --- | --- |
| People may change it | Text `#1D4ED8` on `#FFF9E5` |
| Calculated | Text `#1F2937`, no fill |
| From another sheet | Text `#0B6B4F`, in models whose readers expect it |
| Header | White, bold, on one dark color such as `#1F4E5F` |
| Total | Bold, fill `#F3F5F8`, thin line above |
| Good, bad | `#0B6B4F`, `#B42318`. For text, with a sign or a word |
| Wrong, please look | White on `#B42318`, with a conditional format |

Explain the color of inputs once, in a line near the top. In charts, give the series that the title is about the main color, and the others gray.

## Formulas that last

- Each assumption stands in a cell of its own with a label and a source. Formulas point at it: `=B5*(1+Inputs!$C$8)`, never `=B5*1.05`.
- One formula for a whole row or column, filled with `copy`. An exception in the middle is a mistake that nobody finds.
- Sum with names of a table, such as `=SUMIFS(Spending[Amount],Spending[Category],$A5)`. It still works when rows are added.
- Guard against zero: `=IF(B5=0,0,C5/B5)`. Use `IFERROR` only where you know which error comes, since it also hides the others.
- `SUMIFS`, `COUNTIFS`, `INDEX` with `MATCH`, and `EDATE` work in every version. `XLOOKUP`, `FILTER`, `UNIQUE`, and `LET` need Excel 2021 or later.
- `TODAY()` changes each day. For a report, type the date into an input cell.
- Add checks: parts that must add up to the total, a balance that must be zero, rows whose category is unknown. Show them on the first sheet.

## Recipes

Operations for `sheet_edit` or `sheet_create`, for a sheet `Costs` with a header in row 3, items in rows 4 to 8, and a total in row 9.

**Title, header, rows, and total.** The look of a table that is read.

```json
{"op": "format", "range": "'Costs'!A1", "bold": true, "size": 16, "color": "#1F4E5F"}
{"op": "format", "range": "'Costs'!A2", "color": "#5B6472", "size": 10}
{"op": "format", "range": "'Costs'!A3:D3", "bold": true, "color": "#FFFFFF", "fill": "#1F4E5F", "valign": "center", "wrap": true}
{"op": "format", "range": "'Costs'!B3:D3", "align": "right"}
{"op": "format", "range": "'Costs'!A4:D8", "borders": {"inside_horizontal": "thin #D5DAE1", "bottom": "thin #D5DAE1"}}
{"op": "format", "range": "'Costs'!A9:D9", "bold": true, "fill": "#F3F5F8", "borders": {"top": "thin #1F4E5F"}}
{"op": "format", "range": "'Costs'!B4:D9", "number_format": "#,##0;[Red]-#,##0;\"-\""}
```

**Cells that people fill in.** Blue on yellow, and nothing but numbers goes in.

```json
{"op": "format", "range": "'Costs'!B4:C8", "color": "#1D4ED8", "fill": "#FFF9E5"}
{"op": "validation", "range": "'Costs'!B4:C8", "type": "decimal", "operator": ">=", "value": 0, "error": "Give an amount of zero or more."}
```

**A key figure.** Its label above, and a formula as its value.

```json
{"op": "merge", "range": "'Costs'!F1:G1"}
{"op": "format", "range": "'Costs'!F1:G1", "fill": "#F3F5F8", "align": "left", "indent": 1, "valign": "center", "size": 9, "color": "#5B6472"}
{"op": "merge", "range": "'Costs'!F2:G2"}
{"op": "format", "range": "'Costs'!F2:G2", "fill": "#F3F5F8", "align": "left", "indent": 1, "valign": "center", "size": 18, "bold": true, "color": "#1F4E5F", "number_format": "#,##0"}
{"op": "rows", "rows": "'Costs'!1:1", "height": 20}
{"op": "rows", "rows": "'Costs'!2:2", "height": 30}
{"op": "set", "range": "'Costs'!F1", "value": "Left in the budget"}
{"op": "set", "range": "'Costs'!F2", "value": "=D9"}
```

**Good and bad.** Green above zero, red below, and bars in the cells of a column.

```json
{"op": "conditional_format", "range": "'Costs'!D4:D8", "rule": {"type": "cell", "operator": ">", "value": 0}, "format": {"color": "#0B6B4F"}}
{"op": "conditional_format", "range": "'Costs'!D4:D8", "rule": {"type": "cell", "operator": "<", "value": 0}, "format": {"color": "#B42318"}}
{"op": "conditional_format", "range": "'Costs'!C4:C8", "rule": {"type": "data_bar", "color": "#9DBBC6"}}
```

**A check that turns red.** It shows 0 as long as all is well.

```json
{"op": "set", "range": "'Costs'!A11", "values": [["Check: items without a name", "", "=COUNTIFS($A$4:$A$8,\"\",$B$4:$B$8,\">0\")"]]}
{"op": "conditional_format", "range": "'Costs'!C11", "rule": {"type": "formula", "formula": "=$C$11<>0"}, "format": {"color": "#FFFFFF", "fill": "#B42318"}}
```

**A calm chart.** No frame, few lines, one color for what matters.

```json
{"op": "add_chart", "sheet": "Costs", "name": "Plan and actual", "type": "bar", "title": "Travel is the only item over its plan", "categories": "'Costs'!$A$4:$A$8", "at": "F4", "width": 460, "height": 250, "series": [{"name": "'Costs'!$C$3", "values": "'Costs'!$C$4:$C$8", "color": "#1F4E5F"}, {"name": "'Costs'!$B$3", "values": "'Costs'!$B$4:$B$8", "color": "#A9B4C2"}], "legend": "top", "labels": false}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "title", "font": {"size": 12, "bold": true, "color": "#1F2937"}}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "x_axis", "font": {"size": 9, "color": "#5B6472"}, "line": "#D5DAE1"}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "y_axis", "font": {"size": 9, "color": "#5B6472"}, "line": "none"}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "y_gridlines", "line": "#E5E8EC", "line_width": 0.5}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "group", "gap": 60}
{"op": "format_chart", "sheet": "Costs", "name": "Plan and actual", "part": "x_axis", "reversed": true}
```

**Ready to read and to print.** A header that stays, no gridlines, one page wide.

```json
{"op": "freeze", "sheet": "Costs", "rows": 3}
{"op": "sheet_view", "sheet": "Costs", "gridlines": false}
{"op": "page_setup", "sheet": "Costs", "orientation": "portrait", "fit_width": 1, "fit_height": 0, "footer": "&L&A&RPage &P of &N", "repeat_rows": "3:3"}
```

## Check before you hand it over

1. `sheet_read` with `"check": true` finds nothing that you cannot explain.
2. Change one input with `inputs` in `sheet_read`, and see that the results move as they should.
3. Add up one total in another way, from the source, and compare.
4. Draw every sheet with `sheet_render`. No `####`, no cut-off text, no chart on top of cells.
5. Draw the printed pages with `"pages": "1-3"`. Each is readable, and there are no pages with one column.
6. Every number that you typed has a source or is marked as an assumption.
7. The first sheet is the one that opens, and its title and date are right.
