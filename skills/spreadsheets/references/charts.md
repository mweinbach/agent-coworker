# Charts in workbooks

How to make a chart and change every part of it. The examples are entries of `operations` in `sheet_edit`, and work on a sheet `Data` with months in `A2:A7`, `Plan` in B, `Actual` in C, and `Growth` in D. If your tool does not take an operation or field on this page, this version of the app does not have it.

Contents: [Choose](#choose-a-type) · [Make](#make-a-chart) · [Parts](#change-a-part) · [Recipes](#recipes) · [When something fails](#when-something-fails)

## Choose a type

| To show | Type |
| --- | --- |
| Change over time | `line`, or `column` for a few periods |
| A comparison | `bar` when the names are long, else `column` |
| Parts of a whole | `column` with `"stacked": true`, or `pie` and `doughnut` for up to five parts |
| How two numbers belong together | `scatter`, and `bubble` for a third number |
| Several qualities of a few things | `radar` |
| Prices by day | `stock` |
| Amounts that add up over time | `area` with `"stacked": true` |

## Make a chart

```json
{"op": "add_chart", "sheet": "Data", "name": "Costs", "type": "column", "title": "Actual costs passed the plan in May", "range": "Data!A1:C7", "at": "G2", "width": 480, "height": 280, "legend": "bottom"}
{"op": "add_chart", "sheet": "Data", "name": "Trend", "type": "line", "categories": "Data!A2:A7", "series": [{"name": "Data!C1", "values": "Data!C2:C7", "color": "#1F4E78"}], "at": "G20", "y_title": "USD", "number_format": "#,##0", "legend": "none"}
{"op": "add_chart", "sheet": "Data", "name": "Points", "type": "scatter", "categories": "Data!B2:B7", "series": [{"name": "Data!C1", "values": "Data!C2:C7"}], "at": "G38"}
{"op": "add_chart", "sheet": "Data", "name": "Sizes", "type": "bubble", "categories": "Data!B2:B7", "series": [{"name": "Data!C1", "values": "Data!C2:C7", "sizes": "Data!D2:D7"}], "at": "R2"}
{"op": "add_chart", "sheet": "Data", "name": "Profile", "type": "radar", "range": "Data!A1:C7", "at": "R20"}
{"op": "set", "range": "Data!A10", "values": [["Day", "High", "Low", "Close"], ["Mon", 12.4, 11.1, 12.0], ["Tue", 12.9, 11.8, 12.6], ["Wed", 12.7, 11.5, 11.7]]}
{"op": "add_chart", "sheet": "Data", "name": "Prices", "type": "stock", "range": "Data!A10:D13", "at": "R38"}
```

- `range` is the short way: names in the first row, labels in the first column. `series` with `categories` gives you every choice. For `scatter` and `bubble`, `categories` are the x values.
- The series of a `stock` chart stand in the order high, low, close, or open, high, low, close.
- Always give a `name`, so that later operations find the chart. `sheet_read` lists the names.
- Place it beside the data. A chart of 480 by 280 points covers about 10 columns and 19 rows of usual size.

## Change a part

`change_chart` changes the type, the titles, the data, and the colors. `format_chart` changes the look of one `part`.

```json
{"op": "change_chart", "sheet": "Data", "name": "Costs", "colors": ["#A6A6A6", "#1F4E78"]}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "title", "font": {"size": 14, "bold": true, "color": "#1F1F1F"}}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "y_axis", "min": 0, "max": 200, "major": 50, "number_format": "#,##0", "line": "none"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "y_gridlines", "line": "#D9D9D9", "line_width": 0.5}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "x_axis", "rotation": -45, "tick_labels": "low", "font": {"size": 9}}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "legend", "place": "top"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "group", "gap": 60, "overlap": 0}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "labels", "series": 2, "show": ["value"], "position": "outside_end", "number_format": "#,##0"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "series", "series": 2, "point": 5, "fill": "#C55A11"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "error_bars", "series": 2, "by": "percent", "amount": 5, "type": "both"}
{"op": "format_chart", "sheet": "Data", "name": "Trend", "part": "series", "series": 1, "line_width": 2.5, "marker": "circle", "marker_size": 6, "marker_fill": "#FFFFFF"}
{"op": "format_chart", "sheet": "Data", "name": "Trend", "part": "trendline", "series": 1, "add": true, "type": "linear", "forward": 2, "equation": true, "r_squared": true}
{"op": "format_chart", "sheet": "Data", "name": "Sizes", "part": "group", "bubble_scale": 60}
{"op": "format_chart", "sheet": "Data", "name": "Profile", "part": "group", "filled": true}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "plot_area", "fill": "none"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "chart_area", "fill": "background1", "line": "none"}
{"op": "format_chart", "sheet": "Data", "name": "Costs", "part": "chart", "blanks": "gap"}
```

| `part` | What it takes beside `fill`, `line`, `line_width`, `dash`, and `font` |
| --- | --- |
| `chart` | `style` (1 to 48), `blanks` (`gap`, `zero`, `span`), `hidden_cells` |
| `title`, `x_title`, `y_title`, `second_x_title`, `second_y_title` | `text` |
| `legend` | `place` (`top`, `bottom`, `left`, `right`, `none`) |
| `x_axis`, `y_axis`, `second_x_axis`, `second_y_axis` | `min`, `max`, `major`, `minor`, `log` (`null` is automatic), `number_format`, `reversed`, `hidden`, `gridlines`, `minor_gridlines`, `tick_labels` (`next_to`, `low`, `high`, `none`), `ticks` and `minor_ticks` (`none`, `in`, `out`, `cross`), `crosses` (a number, `auto`, `min`, `max`), `rotation` |
| `series` | `series` (1, 2, ...) or `add`, `text` (its name), `values`, `categories`, `type` (`column`, `line`, `area`), `axis` (`first`, `second`), `smooth`, `marker`, `marker_size`, `marker_fill`, `point`, `delete` |
| `labels` | `series`, `show` (`value`, `category`, `series`, `percent`, `legend_key`), `position`, `separator`, `number_format`, `delete` |
| `trendline` | `series`, and `add` or `trendline` (1, 2, ...), `type` (`linear`, `exponential`, `logarithmic`, `polynomial`, `power`, `moving_average`), `order`, `period`, `forward`, `backward`, `intercept`, `equation`, `r_squared`, `delete` |
| `error_bars` | `series`, `by` (`fixed`, `percent`, `std_dev`, `std_error`), `amount`, `type` (`both`, `plus`, `minus`), `caps`, `direction` (`x` or `y`, for scatter and bubble), `delete` |
| `group` | `stacking` (`none`, `stacked`, `percent`), `gap`, `overlap`, `hole`, `angle`, `markers`, `lines`, `smooth`, `bubble_scale`, `filled` |
| `plot_area`, `chart_area`, `x_gridlines`, `y_gridlines`, `x_minor_gridlines`, `y_minor_gridlines` | |

- Colors are `#RRGGBB`, `none`, or in `format_chart` also one of the theme: `accent1`, `accent2 darker 25%`, `text1 lighter 50%`. Those follow the workbook's theme.
- `font` is an object: `bold`, `italic`, `underline`, `size`, `color`, `font`.
- A new trendline needs `"add": true`. To change one, give its number in `trendline`.

## Recipes

**Columns with a line on a second axis**, for an amount and a rate:

```json
{"op": "add_chart", "sheet": "Data", "name": "Mixed", "type": "column", "title": "Costs and growth", "range": "Data!A1:A7,C1:D7", "at": "G56"}
{"op": "format_chart", "sheet": "Data", "name": "Mixed", "part": "series", "series": 2, "type": "line", "axis": "second"}
{"op": "format_chart", "sheet": "Data", "name": "Mixed", "part": "second_y_axis", "number_format": "0%", "min": 0}
```

**One column that stands out**: all gray with `change_chart` and `colors`, then a `fill` for one `point`.

**Several charts with one look**: finish one, copy it with `copy_drawing`, and give the copy other data with `change_chart`.

**A chart that grows with its data**: make the data a table with `add_table`, and add rows with `add_table_rows`.

After each of these, draw the sheet with `sheet_render`. Look for labels that run into each other, a legend with one entry, and a chart on top of cells.

## When something fails

| You see | Do this |
| --- | --- |
| No drawing with this name | `sheet_read` lists the charts of each sheet. Names keep their capitals and spaces. |
| Two charts have the same name | Say which with `nth` (1, 2, ...). |
| The chart is empty | The range has text in place of numbers, or the names are missing. Read it with `"as": "json"`. |
| The labels are numbers and became a series | Use `categories` and `series` in place of `range`. |
| A growth rate looks flat beside large amounts | Put it on the second axis, as in the recipe. |
| The field does not go with this part | The table above says where it belongs. |
