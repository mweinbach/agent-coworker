# Operations for slides_edit

Each line is one entry of `operations`. Shape ids come from `slides_read`.

## Slides

```text
{"op": "add_slide", "layout": "Two Content", "title": "Next steps", "position": 2, "ref": "next"}
{"op": "duplicate_slide", "slide": "s257", "ref": "copy"}
{"op": "copy_slides", "from_file": "roadmap.pptx", "slides": [2, 3], "position": 4}
{"op": "move_slide", "slide": "copy", "position": 1}
{"op": "delete_slide", "slides": ["copy"]}
{"op": "set_layout", "slide": "next", "layout": "Title Only"}
{"op": "hide_slide", "slide": "next"}
{"op": "set_notes", "slide": "s257", "text": "Mention the pilot."}
{"op": "set_background", "slide": "next", "fill": {"colors": ["background1", "accent1 lighter 80%"], "angle": 90}}
{"op": "set_transition", "all": true, "type": "fade"}
{"op": "set_footer", "slide_numbers": true, "footer": "Confidential"}
```

- `copy_slides` copies one slide, several, or `all`, from the deck itself or from `from_file`. Slide ids and positions in `slides` are those of the file they come from, and `position` is where the first copy goes.
- Copies take on the colors, fonts, and slide size of the deck. Each one uses the layout with the same name, or else one of the same kind. If there is none, its own layout comes along. Notes, charts, and pictures come along too. Comments do not.

## Text

```text
{"op": "set_text", "slide": "s257", "shape": "3", "text": ["First point", {"text": "A detail", "level": 2}, {"runs": [{"text": "Only "}, {"text": "one", "bold": true}, {"text": " left"}]}]}
{"op": "format_text", "slide": "s257", "shape": "3", "find": "First", "color": "accent2", "bold": true}
{"op": "format_text", "slide": "s257", "shape": "3", "paragraphs": [1], "size": 24, "space_after": 6}
{"op": "replace_text", "find": "2026", "replace": "2027", "notes": true}
{"op": "add_text_box", "slide": "s257", "x": 54, "y": 440, "width": 400, "text": "Source: internal data", "size": 12, "color": "text2", "ref": "source"}
```

- `format_text` changes the whole shape. `paragraphs` limits it to some paragraphs, counted from 1, also for `bullet`, `level`, and `align`. `find` limits it to some words.

## Shapes, lines, and pictures

```text
{"op": "add_shape", "slide": "next", "geometry": "rounded_rectangle", "x": 100, "y": 180, "width": 180, "height": 80, "text": "Start", "fill": "accent1", "ref": "start"}
{"op": "add_shape", "slide": "next", "geometry": "decision", "x": 420, "y": 170, "width": 180, "height": 100, "text": "OK?", "fill": "accent2", "ref": "check"}
{"op": "add_line", "slide": "next", "from_shape": "start", "to_shape": "check", "style": "elbow", "end_arrow": "triangle"}
{"op": "add_picture", "slide": "next", "path": "office.png", "x": 680, "y": 160, "width": 220, "alt_text": "Our office", "ref": "photo"}
{"op": "replace_picture", "shape": "photo", "path": "team.png"}
{"op": "set_position", "shape": "photo", "x": 700, "y": 300, "rotation": 5}
{"op": "format_shape", "shape": "start", "fill": "accent1 darker 25%", "line": {"color": "accent1", "thickness": 2, "dash": "dash"}, "shadow": false}
{"op": "order_shape", "shape": "photo", "to": "back"}
{"op": "align_shapes", "shapes": ["start", "check"], "to": "middle"}
{"op": "distribute_shapes", "shapes": ["start", "check", "photo"], "direction": "horizontal"}
{"op": "group_shapes", "shapes": ["start", "check"], "name": "Flow", "ref": "flow"}
{"op": "ungroup_shapes", "shape": "flow"}
{"op": "duplicate_shape", "shape": "start", "x": 100, "y": 340, "ref": "again"}
{"op": "add_slide", "layout": "Blank", "ref": "detail"}
{"op": "copy_shapes", "shapes": ["start", "check"], "to_slide": "detail"}
{"op": "copy_shapes", "from_file": "roadmap.pptx", "slide": 2, "shapes": ["2"], "to_slide": "detail"}
{"op": "set_alt_text", "shape": "photo", "text": "The team in the new office"}
{"op": "delete_shape", "shape": "again"}
```

- A line made with `from_shape` and `to_shape` stays attached. When one of those shapes moves or changes size, its end moves too. Lines inside a turned or flipped group stay where they are.
- `copy_shapes` keeps the position. It moves the copies a little when they would cover the originals exactly. Lines between shapes that are copied together stay attached. With `from_file`, the ids are those of the other deck.
- A single shape is aligned to the slide, and several to each other. Set `relative_to` to `slide` or `selection` to choose. `distribute_shapes` makes the gaps equal: between the outer two shapes, or over the whole slide.
- Placeholders and tables cannot be grouped, as in PowerPoint. A shape inside a group keeps its id, also after `ungroup_shapes`. Grouping and ungrouping remove the animations of what they change.
- In some files several shapes share an id. When an operation has to give such shapes new ids, its answer lists them as `new_ids`, from old to new. Use the new ids from then on.

## Tables and charts

```text
{"op": "add_slide", "layout": "Two Content", "title": "Numbers", "ref": "data"}
{"op": "add_table", "slide": "data", "placeholder": "3", "style": "minimal", "rows": [["Team", "Cost"], ["Sales", 4.2], ["Product", 3.8]], "ref": "costs"}
{"op": "insert_table_rows", "shape": "costs", "position": 3, "values": [["Support", 1.1]]}
{"op": "insert_table_columns", "shape": "costs", "values": [["Share", "46%", "12%", "42%"]]}
{"op": "set_table_cells", "shape": "costs", "row": 2, "column": 2, "values": [[4.5]]}
{"op": "set_table_cells", "shape": "costs", "cells": [{"row": 1, "column": 1, "fill": "accent1", "color": "background1"}]}
{"op": "merge_table_cells", "shape": "costs", "row": 4, "column": 2, "rows": 1, "columns": 2}
{"op": "delete_table_columns", "shape": "costs", "position": 3}
{"op": "delete_table_rows", "shape": "costs", "position": 4}
{"op": "add_chart", "slide": "data", "placeholder": "4", "type": "column", "stacked": "stacked", "categories": ["Q1", "Q2"], "series": [{"name": "New", "values": [3, 5]}, {"name": "Renewed", "values": [8, 9]}], "ref": "sales"}
{"op": "set_chart_data", "shape": "sales", "categories": ["Q1", "Q2", "Q3"], "series": [{"name": "New", "values": [3, 5, 6]}, {"name": "Renewed", "values": [8, 9, 9]}], "legend": "right"}
```

- `placeholder` fills an empty placeholder of the layout. Take its id from the answer to `add_slide` or from `slides_read`. Or give `x`, `y`, `width`, and `height`.
- `set_chart_data` keeps the chart's look, and PowerPoint can still open its data. Leave out `categories` to keep them as they are, such as the dates of a time axis.

## The whole deck

```text
{"op": "set_theme_colors", "colors": {"accent1": "#0F766E", "accent2": "#B45309"}}
{"op": "set_theme_fonts", "heading": "Georgia", "body": "Arial"}
{"op": "set_slide_size", "size": "4:3"}
```
