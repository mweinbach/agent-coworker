# Templates for decks

Four finished decks with made-up content, and the scripts that build them. Start from one whenever the user wants a new deck and has no template of their own. It saves the work on layout, so that you can think about the story.

Contents: [Choose](#choose) · [What each file is](#what-each-file-is) · [Build from a script](#build-your-deck-from-a-script) · [Without Python](#without-python) · [A whole example](#a-whole-example) · [Content fields](#content-fields) · [Slides of your own](#slides-of-your-own)

## Choose

| Template | Use it for | Slides |
| --- | --- | --- |
| `results_update` | Results of a quarter, year, or project for a board or a team | Title, key numbers, plan and actual by period, what drove the change, table against the plan, risks, decisions |
| `pitch` | Asking for money or approval: a company, a product, an idea | Title, problem, solution, how it works, market, proof, price, team, what we ask for |
| `project_plan` | Kickoff, steering group, a proposal for a project | Title, goal, what is in and out, timeline, work packages, matrix of risks, next steps |
| `research_report` | Findings of a survey, study, or analysis | Title, question and method, the answer, three findings with charts, what to do, how sure we are |

Look at the finished deck before you choose. Use the skill directory that stands at the top of this skill in place of `SKILL`:

`slides_render` with `{"file": "SKILL/templates/pitch.pptx", "overview": true}`

If none fits, take the closest one and leave out or add slides, or build slides of your own with the same parts ([below](#slides-of-your-own)). When the user gives you a deck of their company, follow that one instead.

## What each file is

| File in `templates/` | What it is |
| --- | --- |
| `pitch.pptx` | The finished deck. Look at it, or edit a copy of it |
| `pitch.content.json` | All of its texts and numbers. Your version of this file is usually the only thing that you write |
| `pitch.py` | The script that makes slides from the content |
| `pitch.tool.json` | What the script wrote: the whole input of `slides_create` |
| `slide_parts.py` | The parts that all four scripts use: cards, numbers, charts, tables, steps, timelines |

Never write into the folder of the skill. It is replaced with each update. Your files go into the user's folder.

## Build your deck from a script

The scripts need Python 3 and nothing else. Library packages are not used.

1. **Write the content.** Read `pitch.content.json`, and write a file with the same fields and the user's content, such as `deck.content.json`.
2. **Run the script.** It checks that no field is missing.

   ```bash
   python3 "SKILL/templates/pitch.py" --content deck.content.json --output deck.json
   ```

3. **Make the deck.**

   ```text
   slides_create {"json_file": "deck.json", "output": "deck.pptx"}
   ```

4. **Look,** and read the `issues`. `text_overflow` means that a text is too long for its place. Shorten it in the content file, delete the deck from your first try, and run steps 2 and 3 again. `slides_create` never writes over a file that is there.

   ```text
   slides_render {"file": "deck.pptx", "overview": true}
   ```

5. **Change details** with `slides_edit`, such as one color or an added picture. Once you have edited the deck by hand, do not build it again, since that would lose those edits.

Delete `deck.json` at the end, and keep `deck.content.json` only when the user will want to build the deck again.

## Without Python

- If `slides_create` lists `json_file`: copy `pitch.tool.json` into the user's folder, change its texts and numbers there, and pass it as `json_file`.
- Otherwise, edit a copy of the finished deck. Read `SKILL/templates/pitch.pptx` with `slides_read`, then pass it as `file` in `slides_edit`, with an `output` in the user's folder. `set_text` changes texts, `set_chart_data` the numbers of a chart, `set_table_cells` a table, and `delete_slide` removes what you do not need.
- At the end, search the deck for texts of the example: the names Northwind, Harbor, and "Example data" must be gone.

## A whole example

The user says: "Make slides for the board about our second quarter. Sales were 4.1 million, plan was 3.8. We lost two big customers. We need to hire a second support lead."

1. Results for a board: `results_update`. Look at the finished deck.
2. Write the titles first: "Sales beat the plan, but we lost two large customers", "Sales grew for the third quarter in a row", and so on. The user gave no numbers by quarter, so look for them in the files of the project, or ask. Never invent them.
3. There is nothing about risks beyond the two customers. Keep the slide with that one risk and what is done about it, or leave it out. To leave a slide out, copy `results_update.py` and `slide_parts.py` into the user's folder and delete its part of the script.
4. The content file, shortened here to two parts:

   ```json
   {"title": "Second quarter results",
    "subtitle": "Board meeting, 14 July 2027",
    "footer": "Board meeting, July 2027",
    "summary": {"title": "Sales beat the plan, but we lost two large customers",
                "numbers": [{"value": "$4.1M", "label": "Sales", "change": "+8% to plan", "good": true},
                            {"value": "2", "label": "Large customers lost", "change": "+2 to last quarter", "good": false}],
                "points": ["Both named slow support as the reason", "A second support lead would bring answers below four hours"]}}
   ```

5. Run the script, make the deck, and look at every slide. The title of slide 3 takes two lines and touches the chart: shorten it and build again.
6. Say where the deck is, which numbers came from where, and what you left out.

## Content fields

The example files show every field. These need some explanation:

| Field | Meaning |
| --- | --- |
| `title` of each part | The title of the slide. One sentence of up to about 55 letters, so that it stays on one line |
| `notes`, `title_notes` | Speaker notes. May be left out |
| `numbers` | `value`, `label`, and in `results_update` a `change` with `good`. Two to four of them |
| `strong` | Which bar gets the color, counted from 1. In a bar chart the last one stands on top |
| `number_format` | As in Excel: `0%`, `0.0`, `"$"0.0"M"`, `+0.0;-0.0;0.0` |
| `reading` | The card beside a chart: `heading`, and `body` as a list of up to three short points |
| `alt_text` | The chart in words, with its numbers, for people who cannot see it |
| `widths`, `number_columns` | Of a table: shares of the width, and the columns, from 1, that are aligned right |
| `start`, `end`, `at` | `project_plan`: places on the timeline, counted in periods from 0. `0.5` is the middle of the first period |
| `likely`, `bad` in `items` of `risks` | `project_plan`: place of a risk in the matrix, from 1 (low) to 3 (high) |
| `chart` in `findings` | `research_report`: `line`, `bar`, `column`, or `scatter`. With `scatter`, each series has `x` and `values` |

## Slides of your own

Copy `slide_parts.py` next to a script of your own in the user's folder. This one makes two slides, and shows the parts that you will use most:

```python
from slide_parts import LEFT, TOP, WIDTH, Deck, points, run


def build(c):
    """Two slides about a pilot."""
    deck = Deck(theme="clean", colors={"accent1": "#0F766E", "background2": "#F0F5F4"}, footer=c["footer"], title=c["title"])
    deck.slide("title", c["title"], subtitle=c["subtitle"])

    page = deck.slide("title_only", c["result"], notes="Pause after the first number.")
    page.numbers(c["numbers"])
    page.text(LEFT, TOP + 180, WIDTH, points(c["points"], size=20, after=18), height=180)
    return deck


if __name__ == "__main__":
    run(build, __file__)
```

| Part | What it makes |
| --- | --- |
| `deck.slide(layout, title, notes, **fields)` | A slide with any layout of `slides_create`. `title_only` gives you the whole area below the title |
| `page.text(x, y, width, text, size, height)` | Text. Pass `points([...])` for a list, or a list of `para(...)` for several looks |
| `page.numbers(items)` | Two to four key numbers in cards |
| `page.cards(items)`, `page.card(...)` | Cards with `heading` and `body`, as high as the longest text needs |
| `page.steps(items)` | Numbered cards with arrows that stay connected |
| `page.chart(x, y, width, height, kind, categories, series, alt_text, strong=..., number_format=...)` | A calm chart with labels |
| `page.reading(item)`, `page.source(text)` | The card beside a chart, and the line with its source |
| `page.table(x, y, width, rows, widths, numbers=..., look=...)` | A table. `look(row, column, text)` formats single cells |
| `page.add(op, **fields)` | Any other operation that `add` takes, such as `add_picture` or `add_line` |
| `columns(n)` | Places and widths of `n` equal columns |

A library such as python-pptx is fine too, when it is installed and you know it better. Then take the sizes, places, and colors from [design.md](design.md), and check the file with `slides_read` and `slides_render` in the same way.
