# Scripts for decks

How a small script and the tools work together, with the data that goes back and forth, every function of the helper module, and examples that you can run as they are. Everything needs only Python and its standard library, except where a library is named.

Contents: [When a script pays off](#when-a-script-pays-off) · [How it works](#how-it-works) · [What the tool gives a script](#what-the-tool-gives-a-script) · [What a script gives the tool](#what-a-script-gives-the-tool) · [The parts](#the-parts) · [Examples](#examples) · [Short patterns](#short-patterns) · [With python-pptx](#with-python-pptx) · [When it goes wrong](#when-it-goes-wrong)

## When a script pays off

| The task | Do this |
| --- | --- |
| One to about ten changes | Call `slides_edit` directly |
| A deck of up to about eight slides with its own texts | Call `slides_create` directly, or start from a template |
| The same slide for many rows, groups, or people | A script |
| Numbers from a CSV, a workbook, or a PDF | A script, so that no number is typed by hand |
| Places that have to be worked out, as in a timeline or an org chart | A script |
| One rule over a whole deck, such as "no text below 12 points" | A script that reads the deck and writes the operations |
| A question about a long deck | A script that only reads and prints |

## How it works

A script never opens the `.pptx`. It writes a JSON file, and the tool makes or changes the deck from it. So every text is measured, every problem comes back in `issues`, and the user can undo the change.

1. **Get the data.** From a CSV, from a workbook with `sheet_read` and `save_to`, or from a deck with `slides_read` and `save_to`.
2. **Run the script.** It reads that, and writes the slides or operations into a new JSON file in the user's folder.
3. **Call the tool** with `json_file` in place of `slides` or `operations`.
4. **Check.** Read `issues` in the answer, and look at the slides with `slides_render`. Correct the script and not the deck, then run all of it again with a new `output`.

`SKILL` stands for the skill directory. Write your own scripts and all files into the user's folder, never into the skill.

Here is the whole round once. The task: the speaker wants the numbers behind each chart in the notes of its slide.

```bash
cp SKILL/templates/results_update.pptx results.pptx
```

```text
slides_read {"file": "results.pptx", "save_to": "results.data.json"}
```

```python
# numbers_in_notes.py
import json

slides = json.load(open("results.data.json", encoding="utf-8"))["slides"]
operations = []
for slide in slides:
    lines = []
    for shape in slide["shapes"]:
        if shape["type"] == "chart":
            # The first row has the names of the series, and the first column the categories.
            head, *rows = shape["data"]
            lines += [f"{row[0]}: " + ", ".join(f"{name} {value}" for name, value in zip(head[1:], row[1:])) for row in rows]
    if lines:
        notes = (slide.get("notes", "") + "\n\nNumbers\n" + "\n".join(lines)).strip()
        operations.append({"op": "set_notes", "slide": slide["slide"], "text": notes})
json.dump({"operations": operations}, open("notes.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
print(len(operations), "slides get numbers")
```

```bash
python3 numbers_in_notes.py
```

```text
slides_edit {"file": "results.pptx", "json_file": "notes.json", "output": "results-notes.pptx"}
slides_read {"file": "results-notes.pptx", "check": true}
```

## What the tool gives a script

`slides_read` with `save_to` writes every slide in full. With `"slides": "3-5"` it writes only those. The file must be new and end in `.json`.

```json
{"slide_count": 7,
 "slides": [
  {"slide": "s258", "position": 3, "layout": "Title Only", "background": "#FFFFFF", "notes": "Say the title first.",
   "shapes": [
    {"id": "2", "type": "text", "name": "Title", "placeholder": "title", "x": 54, "y": 30, "width": 852, "height": 72,
     "text": "Revenue passed the plan for the second quarter in a row", "text_size": 28, "text_color": "#1F2937"},
    {"id": "3", "type": "chart", "name": "Chart 3", "x": 61, "y": 118, "width": 560, "height": 344, "alt_text": "...",
     "chart_type": "column", "points": 4, "data": [["", "Plan", "Actual"], ["Q4 25", "7.4", "7.1"], ["Q1 26", "7.9", "7.8"]]},
    {"id": "4", "type": "table", "name": "Table 4", "x": 61, "y": 122, "width": 838, "height": 308, "row_count": 7,
     "rows": [["Area", "Plan"], ["Revenue, $M", "8.9"]]}]}]}
```

- `slide` is the id for `slide` in every operation. `position` is the number that people see. Ids stay when slides move.
- `id` counts per slide, so always pass `slide` and `shape` together.
- `placeholder` is `title` or `ctrTitle` for the title, `subTitle`, `body`, and `sldNum`, `ftr`, or `dt` at the bottom. Text boxes and shapes have none.
- Lengths are points. Numbers in `data` and `rows` are texts, as the slide shows them. Use `float()`, after you take out `$`, `%`, and commas.
- `text` has a line break between paragraphs. `notes` are missing when there are none, so use `slide.get("notes", "")`.

## What a script gives the tool

For `slides_create`, an object with `slides`, and also `theme`, `colors`, `fonts`, `footer`, and `title` if you like. For `slides_edit`, an object with `operations`. A file that holds only the list works too.

```json
{"theme": "clean", "footer": "Sales by region", "slides": [{"layout": "title", "title": "Sales"}, {"layout": "title_only", "title": "North leads", "add": [{"op": "add_text_box", "x": 61, "y": 130, "width": 400, "text": "391"}]}]}
```

- `file`, `output`, and `in_place` belong in the call and not in the file, so that the user sees what is read and written.
- Give each field either in the call or in the file, never in both.
- All operations work or none does. They run in order, and later ones see what earlier ones did.
- `ref` names something new: `{"op": "duplicate_slide", "slide": "s256", "ref": "copy"}`, and then `"slide": "copy"`. Each name only once in a file.
- Write with `json.dump`, never by putting strings together. Quotation marks in a text would break the file.

## The parts

`SKILL/templates/slide_parts.py` has the grid and the looks of the templates. Either copy it next to your script, or find it with two lines, as every script in `SKILL/examples` does:

```text
import sys
sys.path.insert(0, "SKILL/templates")
from slide_parts import LEFT, TOP, WIDTH, Deck, columns, para, points
```

**The deck**

| Call | What it does |
| --- | --- |
| `Deck(theme="clean", colors=None, fonts=None, footer=None, title=None, is_dark=False)` | Begins a deck. `colors` such as `{"accent1": "#0F766E"}` change the theme. `is_dark=True` for a theme with dark slides, so that quiet text stays readable |
| `deck.slide(layout, title="", notes="", **fields)` | Adds a slide and returns it. `fields` are those of `slides_create`, such as `subtitle`, `body`, or `chart` |
| `deck.arguments()` | The object for `json_file` |
| `run(build, __file__)` | For a script with a content file: gives it `--content` and `--output`, and says which field is missing |

**On a slide** (`page = deck.slide("title_only", "...")`)

| Call | What it does |
| --- | --- |
| `page.text(x, y, width, text, size=16, height=None, **look)` | A text box. `look` takes `color`, `bold`, `align`, `vertical_align`. With `height` it keeps that height |
| `page.panel(x, y, width, height, text="", fill="background2", **look)` | A filled box with round corners and its text |
| `page.card(x, y, width, height, heading, body, fill=..., size=16)` | A heading with a text, or with a list when `body` is a list |
| `page.cards(items, top=126, height=None, size=16)` | One to four cards side by side: `[{"heading": "...", "body": "..."}]` |
| `page.numbers(items, top=126)` | Key numbers: `value`, `label`, and `change` with `good` true or false |
| `page.steps(items, top=138, height=None, gap=44)` | Numbered cards with arrows |
| `page.chart(x, y, width, height, kind, categories, series, alt_text, strong=None, number_format=None, labels=True, axis=False, **more)` | A chart. `series` is `[{"name": "Plan", "values": [1, 2]}]`. `strong` is the series, or with one series the category, that gets the color, from 1 |
| `page.reading(item, x=638, top=130)` | The card beside a chart that is 560 wide: `heading` and `body` |
| `page.source(text)` | The line with the source at the bottom |
| `page.table(x, y, width, rows, widths, numbers=(), total=False, size=14, row_height=34, look=None)` | A table. `widths` are shares, `numbers` the columns aligned right. `look(row, column, text)` returns formats for one cell, or `None` |
| `page.add(op, **fields)` | Any operation. Returns its `ref`, for example for `add_line` |

**Helpers:** `columns(3)` gives `(x, width)` of three equal columns. `para("text", bold=True)` and `points(["a", "b"])` make text for boxes. `card_height(item, width)` says how high a card has to be.

**Places:** the area below the title is `LEFT` 61, `TOP` 118, `WIDTH` 838, `BOTTOM` 482. **Sizes of text:** `BIG` 40, `HEAD` 18, `BODY` 16, `SMALL` 12.

## Examples

Each script is in `SKILL/examples`, with its data next to it. Run the one that is closest with its own data first, and look at the result. Then copy it into the user's folder and change it.

| The user wants | Script |
| --- | --- |
| A chart for each region, product, or team | [slides_from_csv.py](../examples/slides_from_csv.py) |
| Slides from notes or an outline | [deck_from_outline.py](../examples/deck_from_outline.py) |
| The same designed slide for each customer or person | [slide_per_row.py](../examples/slide_per_row.py) |
| New numbers in the charts of last quarter's deck | [update_charts.py](../examples/update_charts.py) |
| Who reports to whom | [org_chart.py](../examples/org_chart.py) |
| A timeline with real dates | [timeline.py](../examples/timeline.py) |
| A careful look at a finished deck | [check_deck.py](../examples/check_deck.py) |

### A chart for each group of a CSV file

*"Here are our sales by region and month. Make a deck for Monday."* The script groups the rows, works out who is ahead, and writes the result into each title. The worst number in the table gets a color.

```bash
python3 SKILL/examples/slides_from_csv.py SKILL/examples/regions.csv --output regions.json
```

```text
slides_create {"json_file": "regions.json", "output": "regions.pptx"}
```

The heart of it is a loop with one slide in it, and a title made of the data:

```text
for one in results:
    word = "above" if one["gap"] >= 0 else "below"
    page = deck.slide("title_only", f"{one['name']} is {abs(one['gap']):.0%} {word} the plan")
    page.chart(LEFT, TOP, WIDTH, 344, "column", months, series, alt_text, strong=2)
```

Change it: other names of columns in step 1, another sentence in step 2. With more than about eight groups, show the best and worst ones and put the rest into the table.

### Slides from an outline

*"Turn these notes into slides."* No coordinates at all: each slide uses a layout, so the user can restyle the deck in one place. The script says which slides have too many points.

```bash
python3 SKILL/examples/deck_from_outline.py SKILL/examples/outline.md --theme forest --output outline.json
```

```text
slides_create {"json_file": "outline.json", "output": "outline.pptx"}
```

Plain points are only the first step. Then look at each slide and ask whether a chart, cards, or a number would say it better.

### One slide for each row, from a slide that was designed once

*"Make this thank-you slide for all our customers."* The slide has `{{name}}` where a value belongs. Copies keep everything: pictures, animations, and the company's layout.

```text
slides_create {"output": "card.pptx", "slides": [{"layout": "content", "title": "{{company}}: {{result}}", "body": "Thank you, {{name}}", "notes": "Ask {{owner}} for details."}]}
slides_read {"file": "card.pptx"}
```

```bash
python3 SKILL/examples/slide_per_row.py SKILL/examples/customers.csv --slide s256 --output cards.json
```

```text
slides_edit {"file": "card.pptx", "json_file": "cards.json", "output": "cards.pptx"}
slides_read {"file": "cards.pptx", "find": "{{"}
```

The operations for one row are `duplicate_slide` with a `ref`, and then `replace_text` with that `ref` as `slide`, so that only the copy changes. The last call finds names that the file had no column for. It should find nothing.

### New numbers in the charts of an existing deck

*"Update the board deck with the fourth quarter."* The script finds each chart by words from the title of its slide, and refuses to guess when two fit. Colors, sizes, and animations stay.

```bash
cp SKILL/templates/results_update.pptx board.pptx
```

```text
slides_read {"file": "board.pptx", "save_to": "board.data.json"}
```

```bash
python3 SKILL/examples/update_charts.py board.data.json SKILL/examples/quarter.csv --output board.json
```

```text
slides_edit {"file": "board.pptx", "json_file": "board.json", "output": "board-q4.pptx"}
slides_render {"file": "board-q4.pptx", "slides": "3", "dpi": 60}
```

A chart with new numbers often needs a new title. Read the titles of the changed slides, the cards beside the charts, and the notes, and correct what is no longer true.

### Who reports to whom

*"Draw our org chart."* Each person without a team takes one column, and a manager stands over the middle of the team. The lines are connected to the boxes, so they follow when the user moves one.

```bash
python3 SKILL/examples/org_chart.py SKILL/examples/people.csv --title "Who leads what" --output people.json
```

```text
slides_create {"json_file": "people.json", "output": "people.pptx"}
```

One slide holds about seven people side by side. For more, the script stops. Then make one slide with the top two levels, and one for each team.

### A timeline with real dates

*"Show the plan from January to June."* A date becomes a place with one line: `x = LEFT + names + days since the first month * scale`. So bars have the right length, and two tasks that overlap do so on the slide too.

```bash
python3 SKILL/examples/timeline.py SKILL/examples/tasks.csv --title "The pilot starts in May" --output tasks.json
```

```text
slides_create {"json_file": "tasks.json", "output": "tasks.pptx"}
```

### A careful look at a deck

*"Is this deck ready?"* The script prints all titles, which should tell the story on their own, and then what to look at: small text, missing descriptions, the same title twice, placeholders that are left, and slides with too many words.

```bash
python3 SKILL/examples/check_deck.py board.data.json
```

It finds only what can be counted. Look at the slides as well.

## Short patterns

The data file from above, `results.data.json`, is enough for all of these.

**Every table and chart of a deck as CSV files.** For the question "send me the numbers behind the slides":

```python
# tables_to_csv.py
import csv
import json

for slide in json.load(open("results.data.json", encoding="utf-8"))["slides"]:
    for shape in slide["shapes"]:
        rows = shape.get("rows") or shape.get("data")
        if rows:
            name = f"slide-{slide['position']}-{shape['id']}.csv"
            with open(name, "w", newline="", encoding="utf-8") as file:
                csv.writer(file).writerows(rows)
            print(name, len(rows), "rows")
```

```bash
python3 tables_to_csv.py
```

**The speaker notes as a script to read from:**

```python
# notes_to_text.py
import json

with open("notes.md", "w", encoding="utf-8") as file:
    for slide in json.load(open("results.data.json", encoding="utf-8"))["slides"]:
        title = next((shape["text"] for shape in slide["shapes"] if shape.get("placeholder") in ("title", "ctrTitle")), "")
        file.write(f"## {slide['position']}. {title}\n\n{slide.get('notes', '(no notes)')}\n\n")
```

```bash
python3 notes_to_text.py
```

**Many replacements at once.** A text that is not there is an error, so the script leaves those out and says so:

```python
# replace_words.py
import json

words = {"customers": "clients", "Partners": "Resellers", "fiscal year": "year"}
slides = json.load(open("results.data.json", encoding="utf-8"))["slides"]
texts = "\n".join(str(shape.get("text", "")) + str(shape.get("rows", "")) for slide in slides for shape in slide["shapes"])
operations = [{"op": "replace_text", "find": old, "replace": new, "match_case": True, "notes": True} for old, new in words.items() if old in texts]
print("Not in the deck:", [old for old in words if old not in texts])
json.dump({"operations": operations}, open("words.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
```

```bash
python3 replace_words.py
```

```text
slides_edit {"file": "results.pptx", "json_file": "words.json", "output": "results-words.pptx"}
```

**An agenda slide from the titles of the deck,** with a link to each slide:

```python
# agenda.py
import json

slides = json.load(open("results.data.json", encoding="utf-8"))["slides"]
operations = [{"op": "add_slide", "layout": "Title Only", "title": "Agenda", "position": 2, "ref": "agenda"}]
for row, slide in enumerate(slides[1:]):
    title = next(shape["text"] for shape in slide["shapes"] if shape.get("placeholder") == "title")
    operations.append({"op": "add_text_box", "slide": "agenda", "x": 61, "y": 126 + row * 52, "width": 838, "height": 40, "text": f"{row + 1}.  {title}", "size": 20, "ref": f"line{row}"})
    operations.append({"op": "format_text", "slide": "agenda", "shape": f"line{row}", "find": title, "link": f"slide:{slide['position'] + 1}"})
json.dump({"operations": operations}, open("agenda.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
```

```bash
python3 agenda.py
```

```text
slides_edit {"file": "results.pptx", "json_file": "agenda.json", "output": "results-agenda.pptx"}
```

A `link` takes `https://...`, `mailto:...`, or `slide:` with a number. The numbers here are one higher than before, since the agenda comes in as slide 2. The link stays with its slide when slides move later.

**One deck for each group.** Give the script the group as an argument, and call `slides_create` once for each JSON file. Write the list of files first, so that none is forgotten.

## With python-pptx

When `python-pptx` is installed and you know it better, build the deck with it. [with_python_pptx.py](../examples/with_python_pptx.py) makes a title, a native chart, a table, and notes.

```bash
python3 SKILL/examples/with_python_pptx.py SKILL/examples/regions.csv --output library.pptx
```

```text
slides_read {"file": "library.pptx", "check": true}
slides_render {"file": "library.pptx", "overview": true}
```

| With the tools | With python-pptx |
| --- | --- |
| A slide is 960 by 540 points | 10 by 7.5 inches until you set `slide_width` and `slide_height`, and its layouts do not follow |
| `"layout": "title_only"` | `deck.slides.add_slide(deck.slide_layouts[5])` |
| `{"op": "add_text_box", ...}` | `page.shapes.add_textbox(left, top, width, height).text_frame` |
| `{"op": "add_chart", "type": "column", ...}` | `CategoryChartData`, then `page.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, ...)` |
| `{"op": "duplicate_slide", ...}` | Not there. Use the tool |
| `alt_text` | Not there. Set `descr` in the XML, as the example does |
| `issues` name text that does not fit | Nothing is measured. Call `slides_read` with `check` |

- `text_frame.text = "..."` throws the looks of the text away. Change `run.text` in an existing deck.
- Open and save with the library keeps what it does not know, but it writes over your file if the name is the same. Always save under a new name.
- Whichever way you build it, `slides_read` with `check` and `slides_render` come last.

## When it goes wrong

| You see | Do this |
| --- | --- |
| `... already exists; pick a new path.` | Tools and `save_to` never write over a file. Use a new name, such as `deck-2.pptx` |
| `... is not valid JSON. It doesn't end with ] or }, so it may be cut off.` | The script stopped halfway, or the file was put together from strings. Use `json.dump` |
| `additional property "titel" is not allowed. It takes: ...` | The name of a field is wrong. The list behind it has the right ones |
| `'file' belongs in the call itself` | Take `file` and `output` out of the JSON file |
| `Operation 7 (set_text): ...` | Count from 1 in the list. Nothing was saved. Correct the script and run it again |
| `KeyError` in the script | The CSV has other names of columns. Print `reader.fieldnames` |
| `ValueError: could not convert string to float: '1,200'` | Take out signs first: `float(text.replace(",", "").strip("$%"))` |
| Strange letters such as `Ã¼` | Open every file with `encoding="utf-8"`, and a CSV from Excel with `"utf-8-sig"` |
| `json_file` is not in the input of your tool | This version does not have it. Print the JSON and pass it as `slides` or `operations` |
| No Python here | Write the JSON file yourself, with the same content, or call the tool directly |
