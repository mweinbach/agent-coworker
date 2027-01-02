# More operations, and recipes

What [operations.md](operations.md) leaves out. Charts have [a page of their own](charts.md). If your tool does not take an operation or field on this page, this version of the app does not have it. The examples in `text` are entries of `operations` in `slides_edit`, and run one after another.

## Equations

```text
{"op": "add_slide", "layout": "Blank", "ref": "math"}
{"op": "add_equation", "slide": "math", "latex": "x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}", "x": 80, "y": 80, "width": 500, "size": 28, "ref": "roots"}
{"op": "set_equation", "shape": "roots", "latex": "E = mc^2"}
{"op": "add_text_box", "slide": "math", "x": 80, "y": 220, "width": 500, "text": [{"runs": [{"text": "The area is "}, {"equation": "\\pi r^2"}, {"text": "."}]}], "size": 20}
```

The text is LaTeX, and people can edit the result in PowerPoint. In JSON, each `\` is written twice.

## Shapes of your own, and lines

```text
{"op": "add_slide", "layout": "Blank", "ref": "draw"}
{"op": "add_shape", "slide": "draw", "points": [[100, 400], [200, 250], [300, 400]], "fill": "accent1", "ref": "peak"}
{"op": "add_shape", "slide": "draw", "points": [[340, 400], [420, 300], [500, 350], [580, 200]], "closed": false, "fill": "none", "line": {"color": "accent2", "thickness": 3}}
{"op": "add_shape", "slide": "draw", "x": 100, "y": 60, "width": 120, "height": 50, "text": "Plan", "ref": "a"}
{"op": "add_shape", "slide": "draw", "x": 400, "y": 60, "width": 120, "height": 50, "text": "Do", "ref": "b"}
{"op": "add_line", "slide": "draw", "from_shape": "a", "to_shape": "b", "end_arrow": "triangle", "ref": "arrow"}
{"op": "connect_line", "shape": "arrow", "to_shape": "peak"}
{"op": "connect_line", "shape": "arrow", "to_shape": "none", "x2": 360, "y2": 160}
```

- `points` are corners in points on the slide, and take the place of `geometry`, `x`, `y`, `width`, and `height`. Several lists make several pieces, or holes where they lie in each other.
- `geometry` takes every preset name of PowerPoint, such as `homePlate`, `leftRightArrow`, or `flowChartDocument`.

## Tables

```text
{"op": "add_table", "slide": "draw", "x": 600, "y": 60, "width": 320, "rows": [["Team", "Plan", "Spent"], ["Sales", 4, 5], ["Care", 2, 2]], "column_widths": [120, 100, 100], "ref": "grid"}
{"op": "merge_table_cells", "shape": "grid", "row": 2, "column": 1, "rows": 2, "columns": 1}
{"op": "split_table_cells", "shape": "grid", "row": 2, "column": 1}
{"op": "set_table_cells", "shape": "grid", "row_heights": [30, 26, 26], "total_row": true}
```

Merging puts the texts of the cells below each other into the first one. Splitting does not spread them out again: fill the cells with `set_table_cells`.

## Layouts of the deck

```text
{"op": "add_layout", "name": "Chart and comment", "copy_of": "Title Only"}
{"op": "add_placeholder", "slide": "layout:Chart and comment", "kind": "chart", "name": "Chart", "x": 54, "y": 120, "width": 560, "height": 350}
{"op": "add_placeholder", "slide": "layout:Chart and comment", "kind": "text", "name": "Comment", "x": 640, "y": 120, "width": 266, "height": 350}
{"op": "rename_layout", "layout": "Chart and comment", "name": "Chart with comment"}
{"op": "add_slide", "layout": "Chart with comment", "title": "A slide with the new layout", "ref": "new"}
{"op": "set_text", "slide": "layout:Chart with comment", "shape": "2", "text": "Click to add a title"}
```

- A layout, or the slide master (`"slide": "master"`), is changed like a slide. Every slide that uses it follows. Look at it with `slides_read` and `slides_render` and `"slides": "layout:Title Only"` or `"master"`.
- `{"op": "delete_layout", "layout": "Quote", "move_to": "Title Only"}` removes one. With `"unused": true` all go that no slide uses. Do that only when the user wants a small template.

## Sections

```text
{"op": "add_section", "slide": "1", "name": "Start"}
{"op": "add_section", "slide": "2", "name": "Results"}
{"op": "rename_section", "section": "Results", "name": "Findings"}
{"op": "move_section", "section": "Findings", "position": 1}
{"op": "delete_section", "section": "Findings"}
```

A section begins at its slide and ends where the next one begins. `move_section` takes its slides along. `delete_section` keeps them, unless `"delete_slides": true`.

## Comments

```text
{"op": "add_comment", "slide": "new", "text": "Which source is this from?", "author": "Ada Example"}
{"op": "reply_comment", "slide": "new", "comment": "1", "text": "The annual survey.", "author": "Ada Example"}
{"op": "edit_comment", "slide": "new", "comment": "1", "text": "Which year is this from?"}
{"op": "resolve_comment", "slide": "new", "comment": "1"}
{"op": "delete_comment", "slide": "new", "comment": "1"}
```

`slides_read` shows comments with their numbers. `1.2` is the second reply to the first one. Leave it to the author to resolve a comment, unless the user asked you to.

## SmartArt

`slides_read` shows the nodes of a diagram, counted from 1. Change them with entries such as:

- `{"op": "set_diagram_text", "slide": "s257", "shape": "4", "texts": ["Plan", null, "Check"]}`: `null` keeps a text.
- `{"op": "add_diagram_node", "slide": "s257", "shape": "4", "text": "Act", "after": 3}`: or `below`, or `before`.
- `{"op": "remove_diagram_node", "slide": "s257", "shape": "4", "node": 2}`

A new diagram cannot be made here. Build it from shapes and lines, which people can edit just as well.

## The file

```text
{"op": "set_properties", "title": "Plan for 2027", "author": "Research team", "subject": "Strategy", "keywords": "plan, 2027"}
```

## Recipes

**A process of steps.** Shapes of one size with `add_shape`, `align_shapes` with `"to": "middle"`, `distribute_shapes`, and `add_line` with `from_shape` and `to_shape`.

**Cards.** Three boxes of 268 points with gaps of 24 fill the 852 points between the margins: `x` at 54, 346, and 638. Put heading and text into the same shape, so that they move together.

**A company template.** Copy it with `slides_edit`, `"operations": []`, and an `output`. `slides_read` lists its layouts. Add slides with them, fill their placeholders, and then delete the sample slides. Use its theme colors, and do not set fonts.

**One slide for each row of a list.** Let a script write the operations to a file, and pass it as `json_file`. [scripting.md](scripting.md) has this one and others.

**Too much text.** Split the slide, or move detail into the notes. Shrinking the text is the last choice.

## When something fails

| You see | Do this |
| --- | --- |
| `Operation 3 (set_text): ...` | The third operation failed, and nothing was saved. Correct it and send all of them again. |
| No shape with this id | Ids count per slide. Read the slide again, and give `slide` too. |
| No layout with this name | The outline of `slides_read` lists the names. |
| `text_overflow` in `issues` | Cut words, enlarge the box, or split the slide. |
| `overlap` in `issues` | Look at the picture. Text on top of a shape on purpose is fine. |
| `empty_placeholder` in `issues` | Fill it or delete it. It does not show in a presentation, but it does while editing. |
| `low_contrast` in `issues` | Use `text1` on light fills and `background1` on dark ones. |
| A font looks different | It is missing on this computer. The answer names it. Say so, and do not change it. |
