# Charts on slides

How to make a chart and change every part of it. The examples are entries of `operations` in `slides_edit`, and run one after another. If your tool does not take an operation or field on this page, this version of the app does not have it.

## Make a chart

```text
{"op": "add_slide", "layout": "Title Only", "title": "Partners bring the growth", "ref": "s"}
{"op": "add_chart", "slide": "s", "type": "column", "categories": ["2024", "2025", "2026"], "series": [{"name": "Direct", "values": [6, 7, 7]}, {"name": "Partners", "values": [2, 5, 9], "color": "accent2"}], "x": 54, "y": 120, "width": 560, "height": 340, "number_format": "$0\"M\"", "legend": "bottom", "alt_text": "Revenue by channel, 2024 to 2026", "ref": "c"}
{"op": "add_slide", "layout": "Blank", "ref": "t"}
{"op": "add_chart", "slide": "t", "type": "scatter", "series": [{"name": "Shops", "x": [1, 2, 3, 4], "values": [5, 9, 8, 14]}], "x": 20, "y": 20, "width": 440, "height": 240, "x_title": "Staff", "y_title": "Sales", "ref": "dots"}
{"op": "add_chart", "slide": "t", "type": "bubble", "series": [{"name": "Markets", "x": [1, 2, 3], "values": [5, 9, 8], "sizes": [10, 40, 25]}], "x": 480, "y": 20, "width": 440, "height": 240, "ref": "bubbles"}
{"op": "add_chart", "slide": "t", "type": "radar", "categories": ["Price", "Speed", "Care"], "series": [{"name": "We", "values": [4, 5, 3]}], "x": 20, "y": 280, "width": 440, "height": 240, "ref": "web"}
{"op": "add_chart", "slide": "t", "type": "stock", "categories": ["Mon", "Tue", "Wed"], "series": [{"name": "High", "values": [12, 14, 13]}, {"name": "Low", "values": [9, 10, 11]}, {"name": "Close", "values": [11, 13, 12]}], "x": 480, "y": 280, "width": 440, "height": 240}
```

- Types: `column`, `bar`, `line`, `area`, `pie`, `doughnut`, `scatter`, `bubble`, `radar`, `stock`, `waterfall`, `treemap`, `sunburst`, `histogram`, `pareto`, `box_whisker`, `funnel`.
- Each series has one value per category, or `null` for a gap. `scatter` and `bubble` have `x` in place of `categories`.
- The data goes into the deck as a small workbook, so people can open and change it in PowerPoint.
- New numbers, names, or series go in with `set_chart_data`, which keeps the look.

## Change a part

```text
{"op": "format_chart", "shape": "c", "part": "y_axis", "min": 0, "max": 10, "major": 2, "line": "none", "font": {"size": 12, "color": "text2"}}
{"op": "format_chart", "shape": "c", "part": "y_gridlines", "line": "text2 lighter 80%", "line_width": 0.5}
{"op": "format_chart", "shape": "c", "part": "group", "gap": 60, "overlap": 0}
{"op": "format_chart", "shape": "c", "part": "series", "series": 1, "fill": "text2 lighter 60%"}
{"op": "format_chart", "shape": "c", "part": "series", "series": 2, "point": 3, "fill": "accent2 darker 25%"}
{"op": "format_chart", "shape": "c", "part": "labels", "series": 2, "show": ["value"], "position": "outside_end", "font": {"size": 14, "bold": true}}
{"op": "format_chart", "shape": "c", "part": "error_bars", "series": 2, "by": "fixed", "amount": 0.5}
{"op": "format_chart", "shape": "c", "part": "legend", "font": {"size": 12}}
{"op": "format_chart", "shape": "dots", "part": "trendline", "series": 1, "add": true, "type": "linear", "dash": "dash"}
{"op": "format_chart", "shape": "dots", "part": "series", "series": 1, "marker": "circle", "marker_size": 9, "marker_fill": "accent1"}
{"op": "format_chart", "shape": "bubbles", "part": "group", "bubble_scale": 60}
{"op": "format_chart", "shape": "web", "part": "group", "filled": true}
{"op": "format_chart", "shape": "c", "part": "series", "series": 2, "type": "line", "axis": "second"}
{"op": "format_chart", "shape": "c", "part": "second_y_axis", "min": 0, "number_format": "$0\"M\""}
```

| `part` | What it takes beside `fill`, `line`, `line_width`, `dash`, and `font` |
| --- | --- |
| `chart` | `style` (1 to 48), `blanks` (`gap`, `zero`, `span`) |
| `title`, `x_title`, `y_title`, `second_x_title`, `second_y_title` | `text` |
| `legend` | `place` (`top`, `bottom`, `left`, `right`, `none`) |
| `x_axis`, `y_axis`, `second_x_axis`, `second_y_axis` | `min`, `max`, `major`, `minor`, `log` (`null` is automatic), `number_format`, `reversed`, `hidden`, `gridlines`, `minor_gridlines`, `tick_labels` (`next_to`, `low`, `high`, `none`), `ticks` and `minor_ticks` (`none`, `in`, `out`, `cross`), `crosses` (a number, `auto`, `min`, `max`), `rotation` |
| `series` | `series` (1, 2, ...), `type` (`column`, `line`, `area`), `axis` (`first`, `second`), `smooth`, `marker`, `marker_size`, `marker_fill`, `point` |
| `labels` | `series`, `show` (`value`, `category`, `series`, `percent`, `legend_key`), `position`, `separator`, `number_format`, `delete` |
| `trendline` | `series`, and `add` or `trendline` (1, 2, ...), `type` (`linear`, `exponential`, `logarithmic`, `polynomial`, `power`, `moving_average`), `order`, `period`, `forward`, `backward`, `intercept`, `equation`, `r_squared`, `delete` |
| `error_bars` | `series`, `by` (`fixed`, `percent`, `std_dev`, `std_error`), `amount`, `type` (`both`, `plus`, `minus`), `caps`, `direction` (`x` or `y`, for scatter and bubble), `delete` |
| `group` | `stacking` (`none`, `stacked`, `percent`), `gap`, `overlap`, `hole`, `angle`, `markers`, `lines`, `smooth`, `bubble_scale`, `filled` |
| `plot_area`, `chart_area`, `x_gridlines`, `y_gridlines`, `x_minor_gridlines`, `y_minor_gridlines` | |

- Colors are theme colors such as `accent1` or `accent1 lighter 40%`, `#RRGGBB`, or `none`. `line` is only the color here. Its width is `line_width`, and its kind `dash`.
- `font` is an object: `bold`, `italic`, `underline`, `size`, `color`, `font`.
- `waterfall`, `treemap`, `sunburst`, `histogram`, `pareto`, `box_whisker`, and `funnel` cannot be changed with `format_chart`.

## What makes a chart on a slide good

1. The title of the slide says what the chart shows. The chart then needs no title of its own.
2. Labels on the columns, or an axis with gridlines, but not both.
3. Gray for what is there to compare with, one strong color for what the slide is about.
4. Text of 12 points or more. A slide has room for about 6 to 8 categories.
5. A source in small text below.

## When something fails

| You see | Do this |
| --- | --- |
| The number of values differs from the categories | Use `null` for a gap. |
| `'x' is required` | Give `x`, `y`, `width`, and `height`, or a `placeholder`. |
| This belongs to `set_chart_data` | Names, values, and the number of series are data. |
| The field does not go with this part | The table above says where it belongs. |
| Labels run into each other in the picture | Fewer labels, `bar` in place of `column`, or a wider chart. |
