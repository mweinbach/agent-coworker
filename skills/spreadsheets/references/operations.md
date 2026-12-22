# Operations

Each of these goes into the `operations` list of `sheet_edit` or `sheet_create`. A field that is not needed can be left out. `sheet` names the sheet when no range does.

## Cells

`set`

```json
{"op":"set","range":"Budget!B2:C3","values":[["Rent",1200],["Total","=SUM(C2:C2)"]]}
```

"values" has one list for each row and may start from a single cell such as "Budget!B2". Use "value" to put one value in every cell of the range; formulas then adjust as when filling down. Or use "sheet" with "cells", such as {"B2": 5, "D9": "=B2*2"}. Text that starts with = is a formula, a date such as "2026-01-31" becomes a date except in a cell with the format "@" (text), ' in front keeps text as text, and null empties a cell. With "array": true, one formula as "value" fills the whole range together, as with Ctrl+Shift+Enter.

`clear`

```json
{"op":"clear","range":"Budget!B2:C9","what":"values"}
```

"what": all, contents (default), values (keeps formulas), formats, or validation (the rules for typing).

`copy`

```json
{"op":"copy","from":"Budget!C2:C2","to":"Budget!C3:C20","what":"all"}
```

Fills the target and adjusts formulas. "what" as in clear, or "validation" for the input rules alone.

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

Notes, comments, and links move with their row. An item of "by" can also have "order": ["Low","Medium","High"] for an own order, "fill": "#FFFF00" or "font_color" to put cells of that color first (or "none"), and "text_as_numbers". Optional: "match_case", and "across": true to sort columns by {"row": 1}.

`link`

```json
{"op":"link","range":"Budget!A5","address":"https://example.com","text":"Source"}
```

An address such as "#Notes!A1" leads to a cell. null removes the link. Optional: "tip", which shows when the pointer is over it.

`note`

```json
{"op":"note","range":"Budget!C4","text":"Checked with the bank.","author":"Finance"}
```

Adds or changes the note of a cell; null as "text" removes the notes and comments of a range. Optional: "visible" (keeps its box open), "width" and "height" of the box in points.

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

`outline`

```json
{"op":"outline","rows":"Budget!2:5"}
```

Groups rows, or "columns" such as "Budget!B:D", one level deeper. "by": -1 takes them out of a group, and "level" 0 to 7 sets how deep they are. "collapsed": true closes the group of these lines, false opens it. For the whole sheet, with "sheet": "show_rows" and "show_columns" show the lines up to a level (1 is only the lines without a group), "clear": true takes all groups apart, and "summary_below" or "summary_right": false says that totals stand above or left of their group.

## Sheets

`add_sheet`

```json
{"op":"add_sheet","name":"Summary","position":1}
```

`copy_sheet`

```json
{"op":"copy_sheet","sheet":"Budget","name":"Budget 2027","position":2}
```

Copies everything: cells, tables, charts, pictures, notes, rules, and print settings. Tables get new names. Without "name" it is called "Budget (2)".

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

Also: "zoom" in percent, "headings", "zeros", and "formulas" (true shows them), "mode" (normal, page_breaks, page_layout), "corner" (the first cell in view), "tabs" for the whole window, and "very_hidden": true with "hidden": true, which only a macro undoes.

`freeze`

```json
{"op":"freeze","sheet":"Budget","rows":1,"columns":0}
```

`protect_sheet`

```json
{"op":"protect_sheet","sheet":"Budget","allow":["select_locked","select_unlocked","format_cells"]}
```

Excel then lets people change only cells with the format "locked": false. Optional: "password". "allow" can have select_locked, select_unlocked (both are usual), format_cells, format_columns, format_rows, insert_columns, insert_rows, insert_links, delete_columns, delete_rows, sort, filter, pivot_tables, objects, scenarios. Operations here still work on a protected sheet.

`unprotect_sheet`

```json
{"op":"unprotect_sheet","sheet":"Budget"}
```

Needs the "password" when there is one.

`allow_edits`

```json
{"op":"allow_edits","name":"Input","range":"Budget!B2:B9"}
```

Cells that can be changed while the sheet is protected. Optional: "password". "sheet" without a "range" removes the name.

`protect_workbook`

```json
{"op":"protect_workbook"}
```

Excel then lets nobody add, delete, rename, move, or hide sheets. Optional: "password".

`unprotect_workbook`

```json
{"op":"unprotect_workbook"}
```

Needs the "password" when there is one.

`document_properties`

```json
{"op":"document_properties","title":"Budget 2026","keywords":"costs","custom":{"Version":3}}
```

Also: subject, comments, category. An empty text removes one. In "custom", a value is a text, a number, or true or false, and null removes it.

## Looks

`format`

```json
{"op":"format","range":"Budget!A1:F1","bold":true,"fill":"#1F3864","color":"#FFFFFF","align":"center"}
```

Also: number_format, italic, underline, strike, font, size, script (super, sub), valign (top, center, bottom), wrap, shrink, indent, rotation, and borders such as {"bottom": "thin #808080"} with all, outline, inside, inside_horizontal, inside_vertical, top, bottom, left, or right. "locked" and "hide_formula" count once the sheet is protected. "pattern" (gray125, gray0625, lightGray, mediumGray, darkGray, lightHorizontal, lightVertical, lightDown, lightUp, lightGrid, lightTrellis, or the same with dark) with "pattern_color" goes over the fill. "gradient" is a fill such as {"angle": 90, "colors": ["#FFFFFF", "#1F3864"]}.

`format_text`

```json
{"op":"format_text","range":"Budget!A1","start":1,"length":6,"bold":true,"color":"#C00000"}
```

The look of some letters of a text. "start" counts from 1, and without "length" it goes to the end. Looks: bold, italic, underline, strike, font, size, color, script (super, sub, none).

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

`change_table`

```json
{"op":"change_table","name":"Costs","totals":true,"column_totals":{"Item":"Total","Cost":"sum"}}
```

Give only what changes: "new_name" (formulas follow), "style" ("none" for no style), "row_stripes", "column_stripes", "first_column", "last_column", "filter_button", "totals" (a row of totals below), and "column_totals", which has for each column sum, average, count, count_numbers, max, min, std_dev, var, none, a formula that starts with =, or a text.

`add_table_column`

```json
{"op":"add_table_column","name":"Costs","at":2,"header":"Region"}
```

The cells to the right make room. Without "at" it goes to the end.

`delete_table_column`

```json
{"op":"delete_table_column","name":"Costs","column":"Region"}
```

Deletes the cells too, and the cells to the right close the gap.

`delete_table`

```json
{"op":"delete_table","name":"Costs"}
```

The cells stay, without the look that the style of the table gave them. Formulas then name the cells.

`auto_filter`

```json
{"op":"auto_filter","range":"Budget!A1:F40"}
```

"remove": true with a sheet takes it away. "columns" hides the rows that do not fit, also in a table: [`{"column":"B","values":["North","South"]}`,`{"column":"C","where":[">=10","<20"]}`]. A column has one of: "values" as the cells show them, with "blanks": true for empty cells and "dates" such as "2024-05" for all days in it; "where" with one or two conditions such as "<>North*", where "any": true needs only one of them; "top" or "bottom": 10, with "percent": true; "average": "above" or "below"; "period" such as today, last_week, this_month, next_quarter, year_to_date, quarter_1, or january; "fill" or "font_color" with a color or "none". A column alone shows all again, columns not named keep their rule, and [] looks at the rows again. "hide_button": true hides the button of a column.

`validation`

```json
{"op":"validation","range":"Budget!E2:E40","type":"list","list":["Open","Paid"],"message":"Choose a status."}
```

Types: list (a list of choices or a range), whole, decimal, date, time, text_length (operator, value, value2), custom (value is a formula), any (only shows the message). Optional: "title" of the message, "error" and "error_title" for a wrong value, "style" (stop, warning, information), "ignore_blank", "dropdown", "show_message", and "allow_other" to accept other values.

`clear_validation`

```json
{"op":"clear_validation","range":"Budget!E2:E40"}
```

`define_name`

```json
{"op":"define_name","name":"TaxRate","refers_to":"=Budget!$B$1"}
```

Optional: "sheet" for a name that only one sheet knows, "hidden", and "comment". To change only these, leave "refers_to" out.

`delete_name`

```json
{"op":"delete_name","name":"TaxRate"}
```

Give the "sheet" for a name that belongs to one.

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

Give only what changes. "rows", "columns", "filters", and "values" are complete lists, and a field that is not in them is taken out only from the lists given. Functions: sum, count, average, max, min, product, count_numbers, std_dev, std_dev_p, var, var_p. "show_as": normal, percent_of_total, percent_of_row, percent_of_column, percent_of, difference, percent_difference, running_total, rank_ascending, rank_descending, index, and others, with "base_field" and "base_item" where one is needed. "fields" has settings by field: sort (ascending, descending, manual), sort_by, sort_in: `{"Product": "Lamp"}` to sort by the values of one column or row, show or hide (items), order, collapsed, subtotals, caption, show_empty, layout, subtotals_at (top, bottom), repeat_labels, blank_lines, filter, calculated items such as {"Coast": "=North+South"} (null removes one), and group: `{"by": ["years","months"], "start": "2024-01-01", "end": "2025-01-01"}` for dates, where the end is the first day that is left out, `{"by": 7}` for groups of days, `{"by": 10, "start": 0, "end": 100}` for numbers, {"groups": `{"West": ["CA","OR"]}`} for others, or null. A filter is {"by": "label", "is": "begins_with", "value": "A"}, `{"by": "date", "is": "between", "value": "2024-01-01", "and": "2024-03-31"}` or a period such as this_month, last_quarter, year_to_date, quarter_1, january, `{"by": "value", "of": "Sum of Sales", "is": ">=", "value": 40}`, `{"by": "top", "of": "Sum of Sales", "count": 10}` with "bottom", "percent", or "sum" as other choices, or null. Also: "source", "new_name", "calculated": `{"Margin": "=Sales-Costs"}` (null removes one), "layout" (compact, outline, tabular), "total_row", "total_column", "subtotals" (top, bottom, none), "repeat_labels", "merge_labels", "blank_lines", "style", "row_stripes", "column_stripes".

`refresh_pivot`

```json
{"op":"refresh_pivot","name":"PivotTable1"}
```

Reads the data again. Without a name, all pivot tables are refreshed, or those of "sheet". A pivot table on another workbook, a database, or another connection takes new rows from a workbook or CSV file with "from_file": "sales.xlsx", and "source" such as "Data!A1:F200" when the file has several sheets. The columns need the same headings. Without that, its layout, filters, and sorting still work, with the copy of the data in the file.

`delete_pivot`

```json
{"op":"delete_pivot","name":"PivotTable1"}
```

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

## Charts, pictures, shapes, and printing

`add_chart`

```json
{"op":"add_chart","sheet":"Budget","type":"column","title":"Costs by month","categories":"Budget!A2:A13","series":[{"name":"Budget!B1","values":"Budget!B2:B13"}],"at":"H2","width":480,"height":280}
```

Types: column, bar, line, area, pie, doughnut, scatter. Instead of "series" and "categories", "range" can name a block such as "Budget!A1:C13" with labels in its first column and names in its first row, or parts of it such as "Budget!A1:A13,C1:C13". An empty list for "series" makes a chart that gets its data later. Optional: name, x_title, y_title, legend (top, bottom, left, right, none), stacked, labels, number_format, a "color" for a series, and "dx" and "dy" for the distance from the corner of the cell. Sizes are in points.

`change_chart`

```json
{"op":"change_chart","sheet":"Budget","name":"Chart 1","type":"line","title":"Costs so far","range":"Budget!A1:B13"}
```

Give only what changes: "type", "title", "x_title", and "y_title" (null removes one), "legend", "labels" (true or false), "number_format", and the data as in add_chart. "colors" has one color for each series, or for each slice of a round chart, such as ["#1F4E78", null]; null keeps one. Everything else stays where the new type has it.

`format_chart`

```json
{"op":"format_chart","sheet":"Budget","name":"Chart 1","part":"y_axis","min":0,"max":500,"major":100,"number_format":"#,##0"}
```

Changes one "part" of a chart. chart_area, plot_area, legend ("place"), title, x_title, y_title ("text"), and all other parts take "fill", "line", "line_width", "dash" (solid, dot, dash, dash_dot, long_dash), and "font" (`{"bold","italic","underline","size","color","font"}`). x_axis, y_axis, second_x_axis, and second_y_axis also take "min", "max", "major", "minor", "log" (null means automatic), "number_format", "reversed", "hidden", "gridlines", "minor_gridlines", "tick_labels" (next_to, low, high, none), "ticks", "minor_ticks" (none, in, out, cross), "crosses" (a number, auto, min, max), and "rotation". x_gridlines and y_gridlines have a line. series needs "series" (1, 2, ...), or "add":true, and takes "text" (its name), "values" and "categories" (a range or a list), "type" (column, line, or area for this series alone), "axis" (first or second), "smooth", "marker", "marker_size", "marker_fill", and "point" for one point. labels needs "series" and takes "show" (any of value, category, series, percent, legend_key), "position", "separator", and "number_format". trendline needs "series" and "add":true or "trendline":1, and takes "type" (linear, exponential, logarithmic, polynomial, power, moving_average), "order", "period", "forward", "backward", "intercept", "equation", and "r_squared". group takes "stacking" (none, stacked, percent), "gap", "overlap", "hole", "angle", "markers", "lines", and "smooth" for all series of one type. "delete":true removes a series, its labels, or a trendline. chart takes "style" (1 to 48), "blanks" (gap, zero, or span for empty cells), and "hidden_cells" (whether they count).

`add_picture`

```json
{"op":"add_picture","sheet":"Budget","path":"logo.png","at":"H2","width":120,"alt_text":"Company logo"}
```

PNG, JPEG, GIF, BMP, TIFF, WebP, EMF, or WMF. Sizes are in points; with only one of "width" and "height" the other follows. Optional: "name", "dx", "dy".

`add_shape`

```json
{"op":"add_shape","sheet":"Budget","type":"rounded_rectangle","at":"H2","width":140,"height":40,"text":"Check this","fill":"#1F3864","color":"#FFFFFF"}
```

Types: rectangle, rounded_rectangle, oval, text_box, button, line, arrow, elbow, curve, right_arrow, left_arrow, up_arrow, down_arrow, star, callout, note, or a name of the file format such as chevron or flowChartDecision. Sizes are in points. Optional: "name", "dx", "dy", and the looks of change_shape.

`change_shape`

```json
{"op":"change_shape","sheet":"Budget","name":"Shape 1","text":"Done","fill":"#C6EFCE","line":"none"}
```

For shapes, text boxes, lines, pictures, charts, and groups; give only what changes. Text: text, font, size, bold, italic, underline, color, align (left, center, right, justify), valign. Look: fill, transparency (0 to 1), line, line_width, dash (solid, dash, dot, dashDot, sysDash, ...), start_arrow, end_arrow, rotation in degrees, flip_horizontal, flip_vertical. Place: at, dx, dy, width, height, order (front, back, forward, backward), placement (move_and_size, move, free). Also: new_name, type, hidden, alt_text, keep_ratio, link with link_tip, and macro, the name of the macro that a click runs. null removes a link or a macro. "nth" as in place_drawing.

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

`delete_drawing`

```json
{"op":"delete_drawing","sheet":"Budget","name":"Chart 1"}
```

Removes a chart, picture, or shape.

`page_setup`

```json
{"op":"page_setup","sheet":"Budget","orientation":"landscape","fit_width":1,"fit_height":0,"repeat_rows":"1:1"}
```

Optional: paper (letter, a4, ...), scale, print_area (one or more ranges with commas between), repeat_columns, gridlines, center, center_vertically, header, footer, margins in inches such as {"left": 0.5, "header": 0.3}, headings, black_and_white, draft, across_first, first_page, row_breaks such as [20, 40] and column_breaks such as ["F"] for the rows and columns that start a page (they replace the old ones), and no_fit to use scale again. 0 pages means as many as needed. "none" ends repeat_rows and repeat_columns.
