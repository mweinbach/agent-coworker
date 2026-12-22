# Operations

Each of these goes into the `operations` list of `sheet_edit` or `sheet_create`. A field that is not needed can be left out. `sheet` names the sheet when no range does.

## Cells

`set`

```json
{"op":"set","range":"Budget!B2:C3","values":[["Rent",1200],["Total","=SUM(C2:C2)"]]}
```

"values" has one list for each row and may start from a single cell such as "Budget!B2". Use "value" to put one value in every cell of the range; formulas then adjust as when filling down. Or use "sheet" with "cells", such as `{"B2": 5, "D9": "=B2*2"}`. Text that starts with = is a formula, a date such as "2026-01-31" becomes a date except in a cell with the format "@" (text), ' in front keeps text as text, and null empties a cell.

`clear`

```json
{"op":"clear","range":"Budget!B2:C9","what":"values"}
```

"what": all, contents (default), values (keeps formulas), or formats.

`copy`

```json
{"op":"copy","from":"Budget!C2:C2","to":"Budget!C3:C20","what":"all"}
```

Fills the target and adjusts formulas. "what" as in clear.

`move`

```json
{"op":"move","from":"Budget!C2:C20","to":"Budget!E2"}
```

Cuts and pastes, also to another sheet. Formulas, names, charts, notes, and rules follow the cells, and what was in the new place is replaced.

`replace`

```json
{"op":"replace","find":"2025","replace":"2026","range":"Budget!A1:F40"}
```

Optional: "whole_cell", "match_case". Without a range or sheet it covers the workbook. Dates, times, and percentages match as they are typed, such as 2026-01-31 or 25%. The answer names cells that were skipped because the new text is no longer such a value.

`sort`

```json
{"op":"sort","range":"Budget!A1:F40","by":[{"column":"C","descending":true}],"header":true}
```

Notes, comments, and links move with their row.

`link`

```json
{"op":"link","range":"Budget!A5","address":"https://example.com","text":"Source"}
```

An address such as "#Notes!A1" leads to a cell. null removes the link.

## Rows and columns

`insert_rows`

```json
{"op":"insert_rows","sheet":"Budget","at":5,"count":2}
```

New rows go before row 5. Formulas, charts, and names follow.

`delete_rows`

```json
{"op":"delete_rows","sheet":"Budget","at":5,"count":2}
```

`insert_columns`

```json
{"op":"insert_columns","sheet":"Budget","at":"C","count":1}
```

`delete_columns`

```json
{"op":"delete_columns","sheet":"Budget","at":"C","count":1}
```

`rows`

```json
{"op":"rows","rows":"Budget!1:1","height":24}
```

"height" in points or "auto". Optional: "hidden".

`columns`

```json
{"op":"columns","columns":"Budget!A:C","width":"auto"}
```

"width" in characters, "auto", or "default". Optional: "hidden".

## Sheets

`add_sheet`

```json
{"op":"add_sheet","name":"Summary","position":1}
```

`rename_sheet`

```json
{"op":"rename_sheet","sheet":"Summary","name":"Overview"}
```

`delete_sheet`

```json
{"op":"delete_sheet","sheet":"Overview"}
```

`move_sheet`

```json
{"op":"move_sheet","sheet":"Budget","position":1}
```

`sheet_view`

```json
{"op":"sheet_view","sheet":"Budget","gridlines":false,"tab_color":"#1F3864","active":true,"hidden":false}
```

`freeze`

```json
{"op":"freeze","sheet":"Budget","rows":1,"columns":0}
```

## Looks

`format`

```json
{"op":"format","range":"Budget!A1:F1","bold":true,"fill":"#1F3864","color":"#FFFFFF","align":"center"}
```

Also: number_format, italic, underline, strike, font, size, valign (top, center, bottom), wrap, shrink, indent, rotation, and borders such as `{"bottom": "thin #808080"}` with all, outline, inside, inside_horizontal, inside_vertical, top, bottom, left, or right.

`merge`

```json
{"op":"merge","range":"Budget!H1:K1","across":false}
```

`unmerge`

```json
{"op":"unmerge","range":"Budget!H1:K1"}
```

`conditional_format`

```json
{"op":"conditional_format","range":"Budget!D2:D40","rule":{"type":"cell","operator":"<","value":0},"format":{"color":"#9C0006","fill":"#FFC7CE"}}
```

Rule types: cell (operator >, >=, <, <=, =, <>, between, not_between; value, value2), formula (formula), text (operator, text), top (count, percent, bottom), average (below), duplicates (unique), blanks (filled), errors, and without a format: color_scale (colors), data_bar (color), icons (set such as "3Arrows", reverse).

`clear_conditional_formats`

```json
{"op":"clear_conditional_formats","range":"Budget!A1:F40"}
```

## Data

`add_table`

```json
{"op":"add_table","range":"Budget!A1:F40","name":"Costs","style":"TableStyleMedium2"}
```

The first row is the header.

`resize_table`

```json
{"op":"resize_table","name":"Costs","range":"Budget!A1:F60"}
```

`auto_filter`

```json
{"op":"auto_filter","range":"Budget!A1:F40"}
```

"remove": true with a sheet takes it away.

`validation`

```json
{"op":"validation","range":"Budget!E2:E40","type":"list","list":["Open","Paid"],"message":"Choose a status."}
```

Types: list (a list of choices or a range), whole, decimal, date, time, text_length (operator, value, value2), custom (value is a formula).

`clear_validation`

```json
{"op":"clear_validation","range":"Budget!E2:E40"}
```

`define_name`

```json
{"op":"define_name","name":"TaxRate","refers_to":"=Budget!$B$1"}
```

`delete_name`

```json
{"op":"delete_name","name":"TaxRate"}
```

## Pivot tables

`create_pivot`

```json
{"op":"create_pivot","source":"Data!A1:F200","sheet":"Summary","rows":["Region","Product"],"columns":["Quarter"],"values":[{"field":"Sales","function":"sum","number_format":"#,##0"}]}
```

The first row of "source" has the field names; it can also be the name of a table. "sheet" is the name of a new sheet; use "at" such as "Data!H3" for a place on a sheet that is there. Optional: "name", "filters", and everything of change_pivot. "overwrite": true replaces cells that are in the way.

`change_pivot`

```json
{"op":"change_pivot","name":"PivotTable1","rows":["Region"],"values":["Sales",{"field":"Sales","name":"Share","show_as":"percent_of_total"}],"fields":{"Region":{"sort":"descending","sort_by":"Sum of Sales","hide":["North"]}}}
```

Give only what changes. "rows", "columns", "filters", and "values" are complete lists, and a field that is not in them is taken out only from the lists given. Functions: sum, count, average, max, min, product, count_numbers, std_dev, std_dev_p, var, var_p. "show_as": normal, percent_of_total, percent_of_row, percent_of_column, percent_of, difference, percent_difference, running_total, rank_ascending, rank_descending, index, and others, with "base_field" and "base_item" where one is needed. "fields" has settings by field: sort (ascending, descending, manual), sort_by, sort_in: {"Product": "Lamp"} to sort by the values of one column or row, show or hide (items), order, collapsed, subtotals, caption, show_empty, filter, calculated items such as {"Coast": "=North+South"} (null removes one), and group: {"by": ["years","months"], "start": "2024-01-01", "end": "2025-01-01"} for dates, where the end is the first day that is left out, {"by": 7} for groups of days, {"by": 10, "start": 0, "end": 100} for numbers, {"groups": {"West": ["CA","OR"]}} for others, or null. A filter is {"by": "label", "is": "begins_with", "value": "A"}, {"by": "date", "is": "between", "value": "2024-01-01", "and": "2024-03-31"} or a period such as this_month, last_quarter, year_to_date, q1, january, {"by": "value", "of": "Sum of Sales", "is": ">=", "value": 40}, {"by": "top", "of": "Sum of Sales", "count": 10} with "bottom", "percent", or "sum" as other choices, or null. Also: "source", "new_name", "calculated": {"Margin": "=Sales-Costs"} (null removes one), "layout" (compact, outline, tabular), "total_row", "total_column", "subtotals" (top, bottom, none), "repeat_labels", "merge_labels", "blank_lines", "style", "row_stripes", "column_stripes".

`refresh_pivot`

```json
{"op":"refresh_pivot","name":"PivotTable1"}
```

Reads the data again. Without a name, all pivot tables are refreshed, or those of "sheet". A pivot table on another workbook, a database, or another connection takes new rows from a workbook or CSV file with "from_file": "sales.xlsx", and "source" such as "Data!A1:F200" when the file has several sheets. The columns need the same headings. Without that, its layout, filters, and sorting still work, with the copy of the data in the file.

`add_slicer`

```json
{"op":"add_slicer","pivot":"PivotTable1","field":"Region","caption":"Sales region","columns":2}
```

Buttons that filter a pivot table by one of its fields, also one that is nowhere in it. "timeline": true makes a timeline for a field with dates instead. With "table" instead of "pivot" it filters the rows of a table by a column. Without "at" it goes beside what it filters. Optional: "sheet", "width" and "height" in points, "style" (SlicerStyleLight1 to 6, SlicerStyleDark1 to 6). Move and delete it with place_drawing and delete_drawing.

`slice`

```json
{"op":"slice","slicer":"Region","select":["North"]}
```

Chooses the items that a slicer lets through. A timeline takes "from" and "to", such as "2024-01-01" and "2024-03-31". "clear": true shows everything again.

`change_slicer`

```json
{"op":"change_slicer","slicer":"Region","caption":"Region","columns":1,"pivots":["PivotTable1"]}
```

Give only what changes: "caption", "show_caption", "columns", "row_height", "style", and "level" of a timeline (years, quarters, months, days). "pivots" is the complete list of pivot tables that it filters, which have to share their data.

`delete_pivot`

```json
{"op":"delete_pivot","name":"PivotTable1"}
```

## Charts and printing

`add_chart`

```json
{"op":"add_chart","sheet":"Budget","type":"column","title":"Costs by month","categories":"Budget!A2:A13","series":[{"name":"Budget!B1","values":"Budget!B2:B13"}],"at":"H2","width":480,"height":280}
```

Types: column, bar, line, area, pie, doughnut, scatter. Instead of "series" and "categories", "range" can name a block such as "Budget!A1:C13" with labels in its first column and names in its first row, or parts of it such as "Budget!A1:A13,C1:C13". Optional: x_title, y_title, legend (top, bottom, left, right, none), stacked, labels, number_format, and a "color" for a series. Sizes are in points.

`change_chart`

```json
{"op":"change_chart","sheet":"Budget","name":"Chart 1","type":"line","title":"Costs so far","range":"Budget!A1:B13"}
```

Give only what changes: "type", "title", "x_title", and "y_title" (null removes one), "legend", "labels" (true or false), "number_format", and the data as in add_chart. "colors" has one color for each series, or for each slice of a round chart, such as ["#1F4E78", null]; null keeps one. Everything else stays where the new type has it.

`place_drawing`

```json
{"op":"place_drawing","sheet":"Budget","name":"Chart 1","at":"H4","width":520,"height":300}
```

Moves or resizes a chart, picture, or shape. "dx" and "dy" are points from the corner of the cell "at". Without "at" it stays where it is. When several have the same name, "nth" (1, 2, ...) says which one, also in change_chart and delete_drawing.

`copy_drawing`

```json
{"op":"copy_drawing","sheet":"Budget","name":"Chart 1","to":"Notes!B2"}
```

Puts another copy of a chart, picture, or shape on a sheet. A chart keeps showing the same cells. Without "to" it goes next to the original. "from_file" names another workbook to copy from; a chart then keeps its values and is linked to that file.

`add_picture`

```json
{"op":"add_picture","sheet":"Budget","path":"logo.png","at":"H2","width":120,"alt_text":"Company logo"}
```

PNG, JPEG, GIF, BMP, TIFF, WebP, EMF, or WMF. Sizes are in points; with only one of "width" and "height" the other follows. Optional: "name", "dx", "dy".

`delete_drawing`

```json
{"op":"delete_drawing","sheet":"Budget","name":"Chart 1"}
```

Removes a chart, picture, or shape.

`page_setup`

```json
{"op":"page_setup","sheet":"Budget","orientation":"landscape","fit_width":1,"fit_height":0,"repeat_rows":"1:1"}
```

Optional: paper (letter, a4, ...), scale, print_area, repeat_columns, gridlines, center, header, footer. 0 pages means as many as needed.
