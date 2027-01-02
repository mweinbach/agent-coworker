# Scripts for documents

How a small script and the tools work together, with the data that goes back and forth, every function of the helper module, and examples that you can run as they are. Everything needs only Python and its standard library, except where a library is named.

Contents: [When a script pays off](#when-a-script-pays-off) · [How it works](#how-it-works) · [What the tool gives a script](#what-the-tool-gives-a-script) · [What a script gives the tool](#what-a-script-gives-the-tool) · [The parts](#the-parts) · [Examples](#examples) · [Short patterns](#short-patterns) · [With python-docx](#with-python-docx) · [When it goes wrong](#when-it-goes-wrong)

## When a script pays off

| The task | Do this |
| --- | --- |
| One to about ten changes | Call `doc_edit` directly |
| A document that you write yourself | Call `doc_create` with `markdown` or `blocks`, or start from a template |
| Tables or sections from a CSV, a workbook, or an answer of another tool | A script, so that no number is typed by hand |
| The same letter for many people | A script |
| A list of changes that somebody sent, each with a reason | A script, with tracked changes |
| One rule over a whole document | A script that reads the blocks and writes the operations |
| A question about a long document, or about two versions | A script that only reads |

## How it works

A script never opens the `.docx`. It writes a JSON file, and the tool makes or changes the document from it. So styles, tracked changes, and restrictions of the author are respected, and the user can undo the change.

1. **Get the data.** From a CSV, from a workbook with `sheet_read` and `save_to`, or from a document with `doc_read` and `save_to`.
2. **Run the script.** It reads that, and writes the blocks or operations into a new JSON file in the user's folder.
3. **Call the tool** with `json_file` in place of `blocks` or `operations`.
4. **Check.** Look at the pages with `doc_render`. Correct the script and not the document, then run all of it again with a new `output`.

`SKILL` stands for the skill directory. Write your own scripts and all files into the user's folder, never into the skill.

Here is the whole round once. The task: a report needs a list of its tables and figures at the end, each with the section where it stands.

```bash
cp SKILL/templates/report.docx report.docx
```

```text
doc_read {"file": "report.docx", "save_to": "report.data.json"}
```

```python
# list_of_tables.py
import json
import re

blocks = json.load(open("report.data.json", encoding="utf-8"))["blocks"]
rows, section = [["Name", "What it shows", "Section"]], ""
for block in blocks:
    if block["type"] == "heading":
        section = block["text"]
    # Captions look like "Table 1. Average of 48 depots."
    found = re.match(r"((?:Table|Figure) \d+)\. (.+)", block.get("text", ""))
    if found:
        rows.append([found[1], found[2], section])
new = [{"type": "heading", "level": 1, "text": "Tables and figures"}, {"type": "table", "rows": rows, "widths": [1, 3, 2]}]
json.dump({"operations": [{"op": "insert", "at": "end", "blocks": new}]}, open("list.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
print(len(rows) - 1, "tables and figures")
```

```bash
python3 list_of_tables.py
```

```text
doc_edit {"file": "report.docx", "json_file": "list.json", "output": "report-list.docx"}
doc_render {"file": "report-list.docx", "overview": true}
```

## What the tool gives a script

`doc_read` with `save_to` writes the whole document. The file must be new and end in `.json`.

```json
{"total": 44,
 "blocks": [
  {"number": 1, "id": "35E4C880", "type": "paragraph", "style": "Title", "text": "Electric vans in city delivery"},
  {"number": 4, "id": "3AE4D05F", "type": "heading", "level": 1, "style": "Heading 1", "text": "Summary"},
  {"number": 5, "id": "39E4CECC", "type": "paragraph", "text": "Depots that moved to electric vans paid 18% less."},
  {"number": 12, "id": "t0E27F815", "type": "table", "style": "Clean Table", "header_rows": 1,
   "rows": [["Cost for each parcel", "Diesel, 2025"], ["Energy", "$0.41"]]}]}
```

- `id` is what operations take as `block`, `before`, `after`, or `table`. The id of a table begins with `t`. Ids stay when other blocks change. `number` does not.
- A paragraph in the normal style has no `style`. Use `block.get("style")`.
- A cell that is merged with the one before it is `null`, so write `cell or ""`. Numbers in cells are texts.
- `text` has no formats in it. When you need them, read that part with `"formatting": true`.

## What a script gives the tool

For `doc_create`, an object with `blocks`, and also `look`, `title`, `page`, `header`, `footer`, or `styles` if you like. For `doc_edit`, an object with `operations`, and `track_changes` and `author` when you need them. A file that holds only the list works too.

```json
{"look": "modern", "title": "Results", "footer": {"right": "Page {PAGE} of {NUMPAGES}"}, "blocks": [{"type": "heading", "level": 1, "text": "North"}, {"type": "table", "rows": [["Month", "Sales"], ["May", "$4,200"]], "column_align": ["left", "right"]}]}
```

- `file`, `output`, and `in_place` belong in the call and not in the file, so that the user sees what is read and written.
- Give each field either in the call or in the file, never in both.
- All operations work or none does. They run in order, and later ones see the text that earlier ones left.
- In the text of a block, `**stars**` stay stars. Bold words are `runs`. The function `para` below makes them for you.
- Write with `json.dump`, never by putting strings together. Quotation marks in a text would break the file.

## The parts

`SKILL/templates/doc_parts.py` has the blocks of the templates. Either copy it next to your script, or find it with two lines, as every script in `SKILL/examples` does:

```text
import sys
sys.path.insert(0, "SKILL/templates")
from doc_parts import bars, bullets, figures, heading, para, table
```

Each function returns one block, and `body` returns a list of them. Put them into the list for `blocks`.

| Call | What it makes |
| --- | --- |
| `heading(text, level=1)` | A heading |
| `para(text, **look)` | A paragraph. `**bold**` and `*italic*` work. `look` takes `space_after`, `align`, `style`, `keep_with_next` |
| `bullets(items, ordered=False)` | A list with bullets, or with numbers from 1 |
| `table(rows, widths, caption=None, numbers=(), total=False)` | A table whose first row is the header. `widths` are shares, `numbers` the columns aligned right, from 1. With `total=True` the last row is bold |
| `figures(items, color, fill)` | Two to four key figures side by side: `[{"value": "18%", "label": "lower cost"}]` |
| `bars(items, color, caption, unit="", steps=40)` | Bars with numbers: `[{"label": "North", "value": 17}]` |
| `signatures(names)` | Lines to sign on: `[{"who": "Example Studio", "name": "Dana Probe"}]` |
| `body(items, color)` | A mix, as in a content file: texts, `{"heading": ...}`, `{"list": ...}`, `{"table": ..., "widths": ...}`, `{"callout": ..., "text": ...}` |
| `runs(text)` | Only the runs, for a cell of a table: `{"runs": runs("**18%** less"), "fill": "EEF4F8"}` |
| `run(build, __file__)` | For a script with a content file: gives it `--content` and `--output`, and says which field is missing |

Blocks without a function are written out: `{"type": "page_break"}`, `{"type": "callout", "title": "...", "text": "..."}`, `{"type": "table_of_contents"}`, or `{"type": "image", "path": "chart.png", "width": 400, "alt": "..."}`.

## Examples

Each script is in `SKILL/examples`, with its data next to it. Run the one that is closest with its own data first, and look at the result. Then copy it into the user's folder and change it.

| The user wants | Script |
| --- | --- |
| A letter for each person in a list, in one document | [letters.py](../examples/letters.py) |
| A report from the answers of a survey, or any table | [report_from_csv.py](../examples/report_from_csv.py) |
| Their own template filled in, also with rows of a table | [fill_template.py](../examples/fill_template.py) |
| A list of changes as redlines with comments | [redlines.py](../examples/redlines.py) |
| What changed between two versions | [compare_versions.py](../examples/compare_versions.py) |
| A careful look at a finished document | [check_document.py](../examples/check_document.py) |

### A letter for each person

*"Write this letter to everybody on the list."* The letter is a text file with `{{name}}` where a value belongs. Before it writes anything, the script checks that every name has a column and that no value is empty.

```bash
python3 SKILL/examples/letters.py SKILL/examples/contacts.csv SKILL/examples/letter.md --output letters.json
```

```text
doc_create {"json_file": "letters.json", "output": "letters.docx"}
doc_render {"file": "letters.docx", "overview": true}
```

The heart of it is one pattern that puts the values in:

```text
own = re.sub(r"\{\{(\w+)\}\}", lambda found: row[found[1]].strip(), text)
```

To get a file for each person, write one JSON file for each row, and call `doc_create` for each. From about ten files on, see [With python-docx](#with-python-docx).

### A report from data

*"Sum up the survey for the management."* For each question, the script works out the most common answer, and where it is most and least common. That sentence comes first, then bars, then the table by site.

```bash
python3 SKILL/examples/report_from_csv.py SKILL/examples/survey.csv --title "How patients book" --output survey.json
```

```text
doc_create {"json_file": "survey.json", "output": "survey.docx"}
```

Sentences from a script all sound alike. Read them, and rewrite the ones that matter with what you know about the topic. The numbers stay as the script made them.

### The user's own template

*"Fill in our offer."* The document has `{{customer}}` in its text, and a table with one sample row. The script puts new rows after the sample, which takes over its looks, and then deletes the sample.

```text
doc_create {"output": "offer.docx", "markdown": "# Offer for {{customer}}\n\n{{date}}\n\nWe are happy to offer our work on **{{project}}**.\n\n| Part | Days | Price |\n|---|---:|---:|\n| {{part}} | {{days}} | {{price}} |\n\nThe total is {{total}}."}
doc_read {"file": "offer.docx", "save_to": "offer.data.json"}
```

```bash
python3 SKILL/examples/fill_template.py offer.data.json SKILL/examples/offer.json --output offer.filled.json
```

```text
doc_edit {"file": "offer.docx", "json_file": "offer.filled.json", "output": "offer-lakeside.docx"}
doc_read {"file": "offer-lakeside.docx", "save_to": "offer-lakeside.data.json"}
```

```bash
python3 SKILL/examples/check_document.py offer-lakeside.data.json
```

The first call only stands in for the user's file. The last script names every `{{...}}` that is left. Work out the total in the script too when the rows have numbers, in place of trusting the one that was given.

### A list of changes as redlines

*"Put the changes from this list into the contract, so that the other side can see them."* Each change becomes a tracked change, with its reason as a comment at the first place. The script says what it did not find.

```bash
python3 SKILL/examples/redlines.py report.data.json SKILL/examples/changes.csv --output redlines.json
```

```text
doc_edit {"file": "report.docx", "json_file": "redlines.json", "output": "report-redlines.docx"}
doc_render {"file": "report-redlines.docx", "overview": true, "changes": true}
```

`track_changes` and `author` stand in the JSON file beside the operations. The comment has to come before the change, while its words are still there.

### What changed between two versions

*"What is different in the new version?"* The script lines up both texts by passage and writes a table with before and after.

```text
doc_read {"file": "report-redlines.docx", "save_to": "report-new.data.json"}
```

```bash
python3 SKILL/examples/compare_versions.py report.data.json report-new.data.json --output changes.json
```

```text
doc_create {"json_file": "changes.json", "output": "what-changed.docx"}
```

It compares words, not looks. A passage that moved shows up as gone in one place and new in another.

### A careful look at a document

*"Is this ready to send?"* The script prints the headings, which should tell the story on their own, and then what to look at: levels that are skipped, empty sections, very long sentences, placeholders that are left, and tables that the text never mentions.

```bash
python3 SKILL/examples/check_document.py report.data.json
```

It finds only what can be counted. Read the document as well.

## Short patterns

The data file from above, `report.data.json`, is enough for all of these.

**Every table as a CSV file:**

```python
# tables_to_csv.py
import csv
import json

count = 0
for block in json.load(open("report.data.json", encoding="utf-8"))["blocks"]:
    if block["type"] == "table" and block["header_rows"]:
        count += 1
        with open(f"table-{count}.csv", "w", newline="", encoding="utf-8") as file:
            csv.writer(file).writerows([cell or "" for cell in row] for row in block["rows"])
print(count, "tables")
```

```bash
python3 tables_to_csv.py
```

**Only one section,** from its heading to the next one of the same level or above:

```python
# one_section.py
import json

blocks = json.load(open("report.data.json", encoding="utf-8"))["blocks"]
start = next(i for i, block in enumerate(blocks) if block["type"] == "heading" and block["text"] == "Charging was the weak point")
end = next((i for i in range(start + 1, len(blocks)) if blocks[i]["type"] == "heading" and blocks[i]["level"] <= blocks[start]["level"]), len(blocks))
print("From", blocks[start]["id"], "to", blocks[end - 1]["id"])
print("\n".join(block.get("text", "(table)") for block in blocks[start:end]))
```

```bash
python3 one_section.py
```

With the two ids, `{"op": "delete", "block": "...", "to": "..."}` or `{"op": "move", ...}` works on the whole section.

**Color the cells of a table by their value:**

```python
# color_cells.py
import json

operations = []
for block in json.load(open("report.data.json", encoding="utf-8"))["blocks"]:
    if block["type"] != "table" or not block["header_rows"]:
        continue
    for r, row in enumerate(block["rows"], 1):
        for c, cell in enumerate(row, 1):
            if (cell or "").startswith("+"):
                operations.append({"op": "format_cells", "table": block["id"], "row": r, "column": c, "cell_format": {"text_format": {"color": "B42318", "bold": True}}})
json.dump(operations, open("color_cells.json", "w", encoding="utf-8"), indent=1)
```

```bash
python3 color_cells.py
```

```text
doc_edit {"file": "report.docx", "json_file": "color_cells.json", "output": "report-colors.docx"}
```

**A list of terms, sorted, from a text with "Term: meaning" on each line:**

```python
# glossary.py
import json

lines = """Depot: The place where vans are loaded and charged
Tour: All stops of one van on one day
Charger: The device that loads the battery of a van"""
pairs = sorted(line.split(": ", 1) for line in lines.splitlines())
blocks = [{"type": "heading", "level": 1, "text": "Terms"}, {"type": "table", "rows": [["Term", "Meaning"], *pairs], "widths": [1, 3]}]
json.dump({"operations": [{"op": "insert", "at": "end", "blocks": blocks}]}, open("glossary.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
```

```bash
python3 glossary.py
```

```text
doc_edit {"file": "report.docx", "json_file": "glossary.json", "output": "report-terms.docx"}
```

**Numbers from a workbook.** Call `sheet_read` with `save_to`, and use `["ranges"][0]["values"]` as the rows of `table(...)`. Write them as people read them: `f"${value:,.0f}"`, `f"{value:.0%}"`.

## With python-docx

When `python-docx` is installed, one script can write many files at once. [with_python_docx.py](../examples/with_python_docx.py) makes one letter for each row, with styles, a table, and a page number.

```bash
python3 SKILL/examples/with_python_docx.py SKILL/examples/contacts.csv --folder letters
```

```text
doc_read {"file": "letters/harbor-tools.docx"}
doc_render {"file": "letters/harbor-tools.docx"}
```

| With the tools | With python-docx |
| --- | --- |
| `"look": "modern"` sets all styles | Change `document.styles["Normal"]` and each `Heading 1` to `3` yourself |
| `{"type": "heading", "level": 1}` | `document.add_heading("...", level=1)` |
| `runs` | `paragraph.add_run("...").bold = True` |
| `"footer": {"right": "{PAGE}"}` | A field in XML, as the example does |
| `track_changes`, comments with a place | Changes are not there. Use the tool |
| `{"type": "table_of_contents"}` | Not there. Use the tool |

- `paragraph.text = "..."` throws the looks of the words away. Change `run.text` in an existing document.
- Words are often split over several runs, so a search in `run.text` misses them. `replace_text` of `doc_edit` finds them.
- Look at one or two of the files with `doc_render`, and compare the number of files with the number of rows.

## When it goes wrong

| You see | Do this |
| --- | --- |
| `... already exists; pick a new path.` | Tools and `save_to` never write over a file. Use a new name, such as `report-2.docx` |
| `... is not valid JSON. It doesn't end with ] or }, so it may be cut off.` | The script stopped halfway, or the file was put together from strings. Use `json.dump` |
| `additional property "..." is not allowed. It takes: ...` | The name of a field is wrong. The list behind it has the right ones |
| `'file' belongs in the call itself` | Take `file` and `output` out of the JSON file |
| `operations[7] (set_text): ...` | The eighth operation failed, since these count from 0. Nothing was saved |
| No block with this id | The document changed since `save_to`. Read it again into a new file |
| `KeyError` in the script | The CSV has other names of columns. Print `reader.fieldnames` |
| Strange letters such as `Ã¼` | Open every file with `encoding="utf-8"`, and a CSV from Excel with `"utf-8-sig"` |
| `json_file` is not in the input of your tool | This version does not have it. Print the JSON and pass it as `blocks` or `operations` |
| No Python here | Write the JSON file yourself, with the same content, or call the tool directly |
