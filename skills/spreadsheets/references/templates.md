# Templates for workbooks

Three finished workbooks with made-up numbers, and the scripts that build them. Every result in them is a formula, so they go on working when somebody types new numbers. Start from one whenever the user wants a new workbook of that kind and has none of their own.

Contents: [Choose](#choose) · [What each file is](#what-each-file-is) · [Build from a script](#build-your-workbook-from-a-script) · [Without Python](#without-python) · [A whole example](#a-whole-example) · [Content fields](#content-fields) · [Workbooks of your own](#workbooks-of-your-own)

## Choose

| Template | Use it for | Sheets |
| --- | --- | --- |
| `budget` | Plan and spending over a year, for a team, a project, or a household | Summary with charts and a check, Plan by category and month, Spending as a table that people add rows to |
| `forecast_model` | Several years ahead, with assumptions and three scenarios | Summary with charts and checks, Inputs with sources, and one sheet each for Low, Base, and High |
| `sales_dashboard` | Many rows of data that people want to see by month, region, and product | Dashboard with key figures and charts, a pivot table with buttons to filter, the data as a table |

For a list, a tracker, or a small calculation, `sheet_create` with `"table": true` is enough.

Look at the finished workbook before you choose. Use the skill directory that stands at the top of this skill in place of `SKILL`:

`sheet_render` with `{"file": "SKILL/templates/budget.xlsx", "sheet": "Summary"}`, and `sheet_read` with `"show": "formulas"` to see how it calculates.

When the user gives you a workbook, change that one. Do not move their numbers into a template unless they ask for it.

## What each file is

| File in `templates/` | What it is |
| --- | --- |
| `budget.xlsx` | The finished workbook. Look at it, or edit a copy of it |
| `budget.content.json` | All of its texts and numbers. Your version of this file is usually the only thing that you write |
| `budget.py` | The script that makes values, formulas, and looks from the content |
| `budget.tool.json` | What the script wrote: the whole input of `sheet_create` |
| `sheet_parts.py` | The parts that all scripts use: titles, headers, totals, inputs, key figures, charts, print setup |

Never write into the folder of the skill. It is replaced with each update. Your files go into the user's folder.

## Build your workbook from a script

The scripts need Python 3 and nothing else. They do not use openpyxl.

1. **Write the content.** Read `budget.content.json`, and write a file with the same fields and the user's numbers. For data from a CSV file or another workbook, let a few lines of Python write it. `sheet_read` with `"as": "json"` and `save_to` gives you the rows of a workbook.
2. **Run the script.** It checks that no field is missing.

   ```bash
   python3 "SKILL/templates/budget.py" --content team.content.json --output team.json
   ```

3. **Make the workbook.** The answer names every cell with an error.

   ```text
   sheet_create {"json_file": "team.json", "output": "team.xlsx"}
   ```

4. **Check and look.** Compare two or three results with your own calculation from the source. If something is wrong, correct the content file, delete the workbook from your first try, and run steps 2 and 3 again. `sheet_create` never writes over a file that is there.

   ```text
   sheet_read {"file": "team.xlsx", "check": true}
   sheet_render {"file": "team.xlsx", "sheet": "Summary"}
   ```

5. **Change details** with `sheet_edit`. Once you have edited the workbook by hand, do not build it again, since that would lose those edits.

Delete `team.json` at the end.

## Without Python

- If `sheet_create` lists `json_file`: copy `budget.tool.json` into the user's folder, change its values there, and pass it as `json_file`. When the number of rows changes, the formulas, formats, and charts have to change too. In that case the next way is easier.
- Otherwise, edit a copy of the finished workbook: pass `SKILL/templates/budget.xlsx` as `file` in `sheet_edit`, with an `output` in the user's folder. Use `insert_rows` and `delete_rows` inside of the tables, so that formulas and charts follow, and `set` for the values.
- At the end, `sheet_read` with `"check": true` finds nothing, and no number of the example is left.

## A whole example

The user says: "Here is an export of our card payments for this year. I want to see if we stay in the budget. We have 30,000 for travel, 12,000 for software, and 20,000 for events." The file is `payments.csv`.

1. Plan and spending over a year: `budget`.
2. Read `payments.csv`. It has dates, names of shops, and amounts, but no categories. Propose a category for each shop, and tell the user which ones you were unsure about. Payments that fit nowhere get the category "Other" with a plan of 0, so that the total stays complete.
3. The plan is for a year, and the template wants it by month: 30,000 a year is 2,500 a month. Say that you spread it evenly, because events may be in two months only.
4. `months_so_far` is the last month with complete data, not the month of today.
5. Write the content with a few lines of Python from the CSV file, run the script, and make the workbook.
6. Add up the CSV file on your own and compare it with the total of Spending. Look at the check on the Summary: it shows spending whose category is not in the plan.
7. Titles of charts say what the numbers show: "Travel is over the plan since June". Write them after you have seen the result.
8. Say where the file is, whether they stay in the budget, and what you assumed.

## Content fields

| Template | Field | Meaning |
| --- | --- | --- |
| `budget` | `categories` | `name`, and `plan` for each month as one number, or as a list of twelve |
| | `spending` | Rows of date, category, note, amount. Dates are `YYYY-MM-DD` |
| | `months_so_far` | The plan to date covers this many months |
| `forecast_model` | `inputs` | `key`, `name`, `unit`, `values` for Low, Base, and High, and `source`. Keep every `key`, since the formulas use them. Rates are fractions: 0.05 is 5% |
| | `years` | The years of the forecast. Three to ten of them |
| | `question` | What the model should answer. It stands below the title |
| `sales_dashboard` | `sales` | Rows of date, region, product, units, amount, for `year` and the year before |
| | `regions`, `products` | All names that appear in the rows, in the order of the charts |
| all | `money`, `short_money` | Number formats of Excel, such as `#,##0;[Red]-#,##0;"-"` |
| | `charts` | The titles of the charts. Each says what the chart shows |

To change the lines of the forecast itself, such as another kind of cost, copy `forecast_model.py` and `sheet_parts.py` into the user's folder and change the list of lines there.

## Workbooks of your own

Copy `sheet_parts.py` next to a script of your own in the user's folder. This one makes a list of costs with a total and a chart:

```python
from sheet_parts import Book, at, run


def build(c):
    """A list of costs with a total and a chart."""
    b = Book("#1F4E5F")
    items, first = c["items"], 4
    last = first + len(items) - 1
    rows = [[c["title"]], ["US dollars"], ["Item", "Plan", "Actual", "Difference"]]
    rows += [[one["name"], one["plan"], one["actual"], f"=B{first + i}-C{first + i}"] for i, one in enumerate(items)]
    rows.append(["Total", *[f"=SUM({x}{first}:{x}{last})" for x in "BCD"]])
    s = b.sheet("Costs", rows, {"A": 26, "B:D": 14})
    b.title(s, "A1", quiet="A2")
    b.header(s, "A3:D3")
    b.look(s, "B3:D3", align="right")
    b.body(s, f"A{first}:D{last}")
    b.inputs(s, f"B{first}:C{last}")
    b.total(s, f"A{last + 1}:D{last + 1}")
    b.look(s, f"B{first}:D{last + 1}", number_format='#,##0;[Red]-#,##0;"-"')
    b.add("freeze", sheet=s, rows=3)
    b.chart(s, "Costs", "bar", c["chart"], "F3", at(s, f"$A${first}:$A${last}"), [(at(s, "$B$3"), at(s, f"$B${first}:$B${last}")), (at(s, "$C$3"), at(s, f"$C${first}:$C${last}"))])
    b.printed(s, orientation="portrait", repeat="3:3")
    return b.arguments(c["title"])


if __name__ == "__main__":
    run(build, __file__)
```

| Part | What it makes |
| --- | --- |
| `b.sheet(name, values, widths)` | A sheet with its values and formulas from A1 on |
| `b.title`, `b.header`, `b.body`, `b.total` | Looks for the title, the header row, the rows, and the total |
| `b.inputs(sheet, range)` | Blue on light yellow: cells that people may change |
| `b.figure(sheet, first, last, row, number_format)` | A key figure with its label above |
| `b.chart(sheet, name, kind, title, place, categories, series)` | A calm chart. `series` are pairs of the cell with the name and the range of the values |
| `b.sign(sheet, range)` | Green above zero and red below |
| `b.printed(sheet)` | Fits the sheet to the width of a page, with page numbers |
| `b.add(op, **fields)` | Any operation of `sheet_edit` |

openpyxl and XlsxWriter are fine too, when they are installed and you know them better. Then take the formats and colors from [design.md](design.md). Let `sheet_edit` with `"operations": []` calculate the file once, and check it with `sheet_read` and `sheet_render` in the same way.
