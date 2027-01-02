# Scripts for workbooks

How a small script and the tools work together, with the data that goes back and forth, every function of the helper module, and examples that you can run as they are. Everything needs only Python and its standard library, except where a library is named.

Contents: [When a script pays off](#when-a-script-pays-off) · [How it works](#how-it-works) · [What the tool gives a script](#what-the-tool-gives-a-script) · [What a script gives the tool](#what-a-script-gives-the-tool) · [Formulas from a script](#formulas-from-a-script) · [The parts](#the-parts) · [Examples](#examples) · [Short patterns](#short-patterns) · [With openpyxl](#with-openpyxl) · [When it goes wrong](#when-it-goes-wrong)

## When a script pays off

| The task | Do this |
| --- | --- |
| A few cells, a format, a chart | Call `sheet_edit` directly |
| The same formula in many rows | `sheet_edit` with `"value": "=B2*C2"` over the whole range, which fills it down. No script |
| A list of up to about 30 rows that you have in the chat | Call `sheet_create` directly |
| Rows from a CSV, a PDF, or another tool | A script, so that no number is typed by hand |
| Messy data: several notations, doubles, totals in between | A script that also lists what it was not sure about |
| Several files into one | A script |
| A model whose rows or columns depend on the input | A script that writes the formulas |
| A question such as "which invoices are missing?" | A script that only reads and prints |

## How it works

A script never opens the `.xlsx`. It writes a JSON file, and the tool makes or changes the workbook from it. So formulas are calculated at once, errors come back in the answer, charts and pivot tables stay, and the user can undo the change.

1. **Get the data.** From a CSV, or from a workbook with `sheet_read` and `save_to`.
2. **Run the script.** It reads that, and writes sheets or operations into a new JSON file in the user's folder.
3. **Call the tool** with `json_file` in place of `sheets` or `operations`.
4. **Check.** `sheet_read` with `"check": true` lists errors. Compare one total with a number that the script printed. Then look at it with `sheet_render`. Correct the script and not the workbook, and run all of it again with a new `output`.

`SKILL` stands for the skill directory. Write your own scripts and all files into the user's folder, never into the skill.

Here is the whole round once. The task: in a budget, mark every category that used more than its plan, and write a note with the amount.

```bash
cp SKILL/templates/budget.xlsx budget.xlsx
```

```text
sheet_read {"file": "budget.xlsx", "range": "Summary!A4:F13", "save_to": "budget.data.json"}
```

```python
# mark_overruns.py
import json

block = json.load(open("budget.data.json", encoding="utf-8"))["ranges"][0]
head, *rows = block["values"]
left = head.index("Left")
operations = []
for r, row in enumerate(rows, 5):  # The range begins in row 4, so its first category is in row 5.
    if row[0] != "Total" and row[left] < 0:
        operations.append({"op": "format", "range": f"Summary!A{r}:F{r}", "fill": "#FDECEA"})
        operations.append({"op": "note", "range": f"Summary!D{r}", "text": f"{-row[left]:,.0f} over the plan"})
json.dump({"operations": operations}, open("overruns.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
print(len(operations) // 2, "categories are over the plan")
```

```bash
python3 mark_overruns.py
```

```text
sheet_edit {"file": "budget.xlsx", "json_file": "overruns.json", "output": "budget-marked.xlsx"}
sheet_read {"file": "budget-marked.xlsx", "check": true}
```

## What the tool gives a script

`sheet_read` with `save_to` writes values and formulas of a `range`, of several `ranges`, or without both of every sheet. The file must be new and end in `.json`.

```json
{"ranges": [
  {"sheet": "Summary", "range": "A4:C6",
   "values": [["Category", "Plan to date", "Spent"], ["Rent", 37800, 37800], ["Software", 12150, 12965.28]],
   "formulas": {"B5": "=SUMIFS(Plan!$B5:$M5,Plan!$B$4:$M$4,\"<=\"&DATE($B$2,$D$2,1))"}}]}
```

- `values` has one list for each row. Numbers are numbers, empty cells are `null`, and dates are texts such as `"2027-01-31"`. A percentage of 12% is `0.12`.
- A cell with a formula has its result in `values`, and the formula in `formulas` under its address.
- `range` says where the block begins. The cell in row `i` and column `j` of `values`, counted from 0, is `col(first_column + j)` and `first_row + i`.
- A number that somebody typed as text comes as a text: `"1200"` and not `1200`. That is worth a check, since sums leave it out.

## What a script gives the tool

For `sheet_create`, an object with `sheets`, and `operations` that run after the cells are there. For `sheet_edit`, an object with `operations`. A file that holds only the list works too.

```json
{"sheets": [{"name": "Costs", "values": [["Item", "Cost"], ["Rent", 4200], ["Total", "=SUM(B2:B2)"]]}],
 "operations": [{"op": "format", "range": "Costs!B2:B3", "number_format": "$#,##0"}]}
```

- Write numbers as numbers and dates as `"2027-01-31"`. A text that looks like a number needs the format `@` first, or `'` in front: a postal code, an account number, a phone number.
- `file`, `output`, and `in_place` belong in the call and not in the file, so that the user sees what is read and written.
- Give each field either in the call or in the file, never in both.
- All operations work or none does. They run in order, so a row that is inserted moves the addresses of all later ones. Insert from the bottom to the top.
- One `set` with a `values` block for a whole range is much better than one `set` for each cell.
- Write with `json.dump`, never by putting strings together. Formulas are full of quotation marks.

## Formulas from a script

The workbook should go on working after you are gone. So write formulas, and not results that Python worked out.

```text
rows += [[name, units, price, f"=B{r}*C{r}"] for r, (name, units, price) in enumerate(data, 2)]
last = len(rows)
rows.append(["Total", None, None, f"=SUM(D2:D{last})"])
```

- `enumerate(data, 2)` gives the row on the sheet when the data begins in row 2. Most wrong formulas come from counting that by hand.
- Names of sheets with a space or a sign need quotation marks: `'May 2027'!B4`. The function `at` below adds them always.
- `$` fixes: `$B$1` is always that cell. In a formula that you write for each row anyway, you need it only for cells that are the same for all rows.
- Double braces in an f-string give one brace: `f"={{1,2}}"`.
- Functions have English names and commas, whatever language the user's Excel has.
- Let Python work out a total once more and print it. Then compare it with the cell. That finds a range that is one row too short.

## The parts

`SKILL/templates/sheet_parts.py` has the looks of the templates. Either copy it next to your script, or find it with two lines, as every script in `SKILL/examples` does:

```text
import sys
sys.path.insert(0, "SKILL/templates")
from sheet_parts import Book, at, col
```

`book = Book(color="#1F4E5F", font="Arial")` begins a workbook.

| Call | What it does |
| --- | --- |
| `book.sheet(name, values, widths=None, gridlines=False, tab=None)` | A sheet with its values from A1 on. `widths` such as `{"A": 24, "B:F": 12}` |
| `book.title(sheet, place="A1", quiet=None)` | A large title, and `quiet` is the cell with the line below it |
| `book.header(sheet, range)`, `book.body(...)`, `book.total(...)` | Header row, thin lines between rows, bold last row |
| `book.inputs(sheet, range)` | Blue on light yellow: cells that people may change |
| `book.look(sheet, range, **looks)` | Any format: `number_format`, `align`, `bold`, `fill`, `wrap`, `borders` |
| `book.figure(sheet, first, last, row, number_format)` | A key figure over the columns `first` to `last`: label in `row`, value below |
| `book.sign(sheet, range, low=0, good_above=True)` | Green and red text on the two sides of `low` |
| `book.chart(sheet, name, kind, title, place, categories, series, width=460, height=250, number_format=None, labels=False, colors=None)` | A calm chart. `series` is `[("Plan", "'Sales'!B2:B9")]`, and the name may also be the address of a cell |
| `book.printed(sheet, orientation="landscape", repeat=None)` | One page wide, with page numbers. `repeat="4:4"` puts that row on every page |
| `book.add(op, **fields)` | Any operation of `sheet_edit` |
| `book.arguments(title)` | The object for `json_file`. The first sheet is the one that opens |
| `run(build, __file__)` | For a script with a content file: gives it `--content` and `--output`, and says which field is missing |

**Helpers:** `col(28)` is `"AB"`. `at("May 2027", "B2:B9")` is `"'May 2027'!B2:B9"`.

Charts have no fixed place to end: a row is about 15 points high, so a chart of 250 points takes 17 rows. Put the next one at least 19 rows lower.

## Examples

Each script is in `SKILL/examples`, with its data next to it. Run the one that is closest with its own data first, and look at the result. Then copy it into the user's folder and change it.

| The user wants | Script |
| --- | --- |
| A messy export cleaned up | [clean_export.py](../examples/clean_export.py) |
| Several files in one table, with a summary and charts | [dashboard_from_files.py](../examples/dashboard_from_files.py) |
| A model over years with scenarios | [scenario_model.py](../examples/scenario_model.py) |
| A schedule with bars | [gantt.py](../examples/gantt.py) |
| One column filled in by rules | [fill_column.py](../examples/fill_column.py) |
| What changed between two versions of a list | [compare_workbooks.py](../examples/compare_workbooks.py) |
| A careful look at somebody's formulas | [check_model.py](../examples/check_model.py) |

### Clean a messy export

*"Can you make something usable of this?"* The file has semicolons, three notations for dates, `1,200.50` next to `1.150,75`, a double, and a total in between. The script finds the sign between the columns, and has one small function for each kind of value.

```bash
python3 SKILL/examples/clean_export.py SKILL/examples/messy.csv --output payments.json
```

```text
sheet_create {"json_file": "payments.json", "output": "payments.xlsx"}
sheet_render {"file": "payments.xlsx"}
```

What matters most: it guesses nothing. What it could not read stays empty, and the sheet Questions says which line that was. Tell the user about these lines. Whether `03/01/2027` is in January or March only the user knows. `--month-first` changes it.

### Several files, one summary

*"Here are January to March. How did we do?"* The columns may stand in any order. All rows go into one table, with the name of the file that each came from. The summary has only formulas over that table, so it stays right when somebody corrects a row.

```bash
python3 SKILL/examples/dashboard_from_files.py SKILL/examples/january.csv SKILL/examples/february.csv SKILL/examples/march.csv --output sales.json
```

```text
sheet_create {"json_file": "sales.json", "output": "sales.xlsx"}
sheet_read {"file": "sales.xlsx", "check": true}
```

Names of tables make such formulas readable, and they grow with the table:

```text
=SUMIFS(Sales[Amount],Sales[Region],B$4,Sales[Date],">="&$A5,Sales[Date],"<"&EDATE($A5,1))
```

### A model with scenarios

*"What if growth is slower?"* The sheet Drivers has one column for each scenario, and a column "In use" that looks up the chosen one. The model only reads that column. So one cell changes everything.

```bash
python3 SKILL/examples/scenario_model.py SKILL/examples/drivers.json --output plan.json
```

```text
sheet_create {"json_file": "plan.json", "output": "plan.xlsx"}
sheet_read {"file": "plan.xlsx", "range": "Model!A4:F13", "inputs": {"Drivers!B2": "Careful"}}
```

With `inputs`, `sheet_read` shows the results of another scenario and saves nothing. Each line of the model is one entry in a list, with the formula for the first year and the one for later years. `{x}` is the column of the year, and `{p}` the one before:

```text
("New customers", "=Drivers!$B$6", "={p}6*(1+Drivers!$B$7)", "#,##0"),
```

### A schedule that draws its own bars

*"I need a plan that I can change."* The bars are two rules for colors, and no cell is colored by hand. When the user changes a start or a length, they move.

```bash
python3 SKILL/examples/gantt.py SKILL/examples/schedule.csv --title "Schedule" --output schedule.json
```

```text
sheet_create {"json_file": "schedule.json", "output": "schedule.xlsx"}
```

In the rule, `H$4` is the week of the column and `$C5` the start of the row. The `$` decide which part moves from cell to cell, as in any formula that is filled.

### Fill one column by rules

*"Put a category on each of these payments."* Only empty cells get a value, so what the user typed stays. What fits no rule is listed, and that list is for you: decide those rows one by one, or ask.

```text
sheet_create {"output": "costs.xlsx", "sheets": [{"name": "Costs", "values": [["Date", "Text", "Amount", "Category"], ["2027-01-04", "Train to Harbor", 48, null], ["2027-01-06", "Hosting January", 120, null], ["2027-01-09", "Flowers", 35, null], ["2027-01-12", "New printer", 210, "Equipment"], ["2027-01-15", "Hotel Northgate", 180, null]]}]}
sheet_read {"file": "costs.xlsx", "range": "Costs!A1:D6", "save_to": "costs.data.json"}
```

```bash
python3 SKILL/examples/fill_column.py costs.data.json SKILL/examples/rules.csv --look-in Text --write-to Category --output categories.json
```

```text
sheet_edit {"file": "costs.xlsx", "json_file": "categories.json", "output": "costs-2.xlsx"}
```

The first call only stands in for the user's file.

### What changed between two versions

*"What did they change in the list?"* A key, such as the number of an invoice, tells which rows belong together. So rows may have moved. The result has one line for each changed cell, with the difference as a formula.

```text
sheet_edit {"file": "costs-2.xlsx", "output": "costs-3.xlsx", "operations": [{"op": "set", "sheet": "Costs", "cells": {"C3": 130, "B6": "Hotel Westfield"}}]}
sheet_read {"file": "costs-2.xlsx", "range": "Costs!A1:D6", "save_to": "costs-2.data.json"}
sheet_read {"file": "costs-3.xlsx", "range": "Costs!A1:D6", "save_to": "costs-3.data.json"}
```

```bash
python3 SKILL/examples/compare_workbooks.py costs-2.data.json costs-3.data.json --key Text --output differences.json
```

```text
sheet_create {"json_file": "differences.json", "output": "differences.xlsx"}
```

### A careful look at a model

*"Can I trust this workbook?"* The script turns each formula into steps from its own cell. Formulas that were filled across then look the same, and one that differs from both neighbors stands out. It also finds numbers inside of formulas, numbers stored as text, and errors.

```text
sheet_read {"file": "plan.xlsx", "ranges": ["Model!A1:F13", "Drivers!A1:E11"], "save_to": "plan.data.json"}
```

```bash
python3 SKILL/examples/check_model.py plan.data.json
```

`sheet_read` with `"check": true` finds most of this without a script. The script shows how to add rules of your own, such as the numbers that are allowed inside of a formula. Each line is a question and not yet a mistake. Look at the cell before you tell the user that something is wrong.

## Short patterns

**Rows as dictionaries,** so that the code says `row["Amount"]` and not `row[2]`:

```python
# by_category.py
import collections
import json

head, *rows = json.load(open("costs-2.data.json", encoding="utf-8"))["ranges"][0]["values"]
total = collections.Counter()
for row in (dict(zip(head, values)) for values in rows):
    total[row["Category"] or "(none)"] += row["Amount"]
for category, amount in total.most_common():
    print(f"{category:12} {amount:8,.2f}")
```

```bash
python3 by_category.py
```

**One sheet for each group,** all with the same layout:

```python
# sheet_per_category.py
import json
import sys

sys.path.insert(0, "parts")  # The folder with a copy of sheet_parts.py.
from sheet_parts import Book

head, *rows = json.load(open("costs-2.data.json", encoding="utf-8"))["ranges"][0]["values"]
groups = {}
for row in rows:
    groups.setdefault(row[3] or "Other", []).append(row[:3])
book = Book()
for name, own in sorted(groups.items()):
    last = len(own) + 1
    book.sheet(name, [head[:3], *own, ["Total", None, f"=SUM(C2:C{last})"]], {"A": 13, "B": 28, "C": 12})
    book.header(name, "A1:C1")
    book.body(name, f"A2:C{last}")
    book.total(name, f"A{last + 1}:C{last + 1}")
    book.look(name, f"A2:A{last}", number_format="yyyy-mm-dd", align="left")
    book.look(name, f"C2:C{last + 1}", number_format="#,##0.00")
json.dump(book.arguments("Costs by category"), open("by_category.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
```

```bash
cp SKILL/templates/sheet_parts.py parts/sheet_parts.py
python3 sheet_per_category.py
```

```text
sheet_create {"json_file": "by_category.json", "output": "by-category.xlsx"}
```

**A value from another table,** as Python does it, and as the workbook should do it:

```text
prices = dict(zip(names, costs))                        # In the script: prices[name]
f'=IFERROR(INDEX(Prices!$B$2:$B$90,MATCH(A{r},Prices!$A$2:$A$90,0)),"not found")'    # In the workbook
```

Prefer the second when the user may change a price later.

**Which ones are missing?** Two lists, and only a question:

```python
# missing.py
import json

names = lambda path: {row[1] for row in json.load(open(path, encoding="utf-8"))["ranges"][0]["values"][1:]}
before, after = names("costs-2.data.json"), names("costs-3.data.json")
print("Only in the first:", sorted(before - after))
print("Only in the second:", sorted(after - before))
```

```bash
python3 missing.py
```

**Thousands of rows.** Put them into one `sheets` entry with `values`. Ten thousand rows in one call are fine. Then make the formats with one operation for each column, and not for each cell.

## With openpyxl

When `openpyxl` is installed and you know it better, use it. [with_openpyxl.py](../examples/with_openpyxl.py) adds a column of formulas and a sheet with totals to a workbook that is there already.

```bash
python3 SKILL/examples/with_openpyxl.py sales.xlsx --sheet Data --output library.xlsx
```

```text
sheet_read {"file": "library.xlsx", "check": true}
sheet_edit {"file": "library.xlsx", "operations": [], "output": "library-calculated.xlsx"}
```

The library writes formulas without results. Programs that only read values then see empty cells. The last call calculates everything and saves the results.

| With the tools | With openpyxl |
| --- | --- |
| `{"op": "set", "range": "Data!A1", "value": 5}` | `book["Data"]["A1"] = 5` |
| `"value": "=B2*C2"` over a range fills it down | A loop with `f"=B{r}*C{r}"` |
| `{"op": "format", "number_format": "0.0%"}` | `cell.number_format = "0.0%"`, for each cell |
| `{"op": "insert_rows", ...}` moves formulas, names, and charts along | `sheet.insert_rows` moves only the cells. Formulas then point to the wrong rows. Use the tool |
| `save_to` has values and formulas | `load_workbook(path)` has formulas, and `data_only=True` has the last results. Never save the second one |
| Charts, pictures, and pivot tables stay | Some of them change or go when the library saves. Use the tool for such files |

`XlsxWriter` only makes new files. `pandas` is good for joining and grouping, and then `frame.to_excel` or, better, rows for `json_file`: `[list(frame.columns), *frame.astype(object).where(frame.notna(), None).values.tolist()]`.

## When it goes wrong

| You see | Do this |
| --- | --- |
| `... already exists; pick a new path.` | Tools and `save_to` never write over a file. Use a new name, such as `budget-2.xlsx` |
| `... is not valid JSON. It doesn't end with ] or }, so it may be cut off.` | The script stopped halfway, or the file was put together from strings. Use `json.dump` |
| `Object of type date is not JSON serializable` | Write `day.isoformat()` |
| `NaN` in the JSON | It came from `pandas`. Put `None` in its place before you write the file |
| `additional property "..." is not allowed. It takes: ...` | The name of a field is wrong. The list behind it has the right ones |
| `#REF!` or `#VALUE!` in the answer | A formula points past the data, or to a text. Print the formula from the script and count the rows |
| A sum is too small | Numbers that are stored as text. `check_model.py` lists them |
| A date shows as `46053` | The cell needs a `number_format` such as `yyyy-mm-dd` |
| A postal code lost its first zero | Format the column as `@` before you `set` it, or write `'` in front |
| Strange letters such as `Ã¼` | Open every file with `encoding="utf-8"`, and a CSV from Excel with `"utf-8-sig"` |
| `json_file` is not in the input of your tool | This version does not have it. Print the JSON and pass it as `sheets` or `operations` |
| No Python here | Write the JSON file yourself, with the same content, or call the tool directly |
