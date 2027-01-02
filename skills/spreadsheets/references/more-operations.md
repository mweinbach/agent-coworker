# More operations, and recipes

What [operations.md](operations.md) leaves out. If your tool does not take an operation or field on this page, this version of the app does not have it. The examples in `json` are entries of `operations`, and run one after another on a workbook with a sheet `Budget` and a table `Costs` in `Budget!A1:C6`.

## Parts of rows and columns

```json
{"op": "insert_cells", "range": "Budget!F2:G3", "shift": "down"}
{"op": "delete_cells", "range": "Budget!F2:G3", "shift": "up"}
```

Only the cells in these columns move (`down`, `up`), or only those in these rows (`right`, `left`). Use them when something else stands beside the block. Formulas, charts, names, rules, notes, and links follow. `clear` empties cells without moving any.

## Rows of a table

```json
{"op": "add_table_rows", "name": "Costs", "count": 1}
{"op": "add_table_rows", "name": "Costs", "at": 2, "count": 2}
{"op": "delete_table_rows", "name": "Costs", "at": 2, "count": 2}
{"op": "rename_table_column", "name": "Costs", "column": "Actual", "new_name": "Spent"}
{"op": "change_table", "name": "Costs", "totals": true, "column_totals": {"Plan": "sum", "Spent": "sum"}}
```

- `at` counts the rows of data from 1. Without it, new rows go to the end, above a row of totals.
- New rows take on the looks and formulas of the row before. Charts and ranges that cover the whole column grow. The cells below only make room when they are in the way, or with `"push": true`.
- Then fill the new cells with `set`.

## Cell styles

```json
{"op": "format", "range": "Budget!E1", "style": "Heading 1"}
{"op": "format", "range": "Budget!B2:B5", "style": "Input"}
{"op": "format", "range": "Budget!E3", "style": "Good", "bold": true}
{"op": "format", "range": "Budget!E3", "style": "Normal"}
```

Names: `Normal`, `Good`, `Bad`, `Neutral`, `Input`, `Output`, `Calculation`, `Note`, `Title`, `Heading 1` to `Heading 4`, `Total`, `Percent`, `Comma`, `Currency`, `Accent1` to `Accent6`, `20% - Accent1`, and those that the workbook has. A style gives the whole look, and the other fields come on top. `Normal` takes the look away.

## Rules for colors

```json
{"op": "conditional_format", "range": "Budget!B2:B5", "rule": {"type": "cell", "operator": ">", "value": 100}, "format": {"fill": "#FFC7CE", "color": "#9C0006"}}
{"op": "conditional_format", "range": "Budget!C2:C5", "rule": {"type": "data_bar", "color": "#5B9BD5"}}
{"op": "conditional_format", "range": "Budget!A2:C5", "rule": {"type": "formula", "formula": "=$C2>$B2"}, "format": {"bold": true}, "priority": 1}
{"op": "change_conditional_format", "sheet": "Budget", "number": 2, "rule": {"value": 150}}
{"op": "delete_conditional_format", "sheet": "Budget", "number": 3}
```

- `number` is the place of a rule in the order that `sheet_read` lists. It changes when a rule comes or goes.
- In a `formula` for several columns, hold the column with `$`, as in `$C2`. The formula is for the first cell of the range.
- Text needs no quotation marks here: `"value": "Late"`.

## Formulas that use their own result

```json
{"op": "calculation", "circles": true, "rounds": 100, "change": 0.001}
```

Only for models that need it, such as interest on an average balance. Otherwise, a circle is a mistake in a formula: find it with `"check": true` and correct it.

## Recipes

**A model with assumptions.** One sheet `Inputs` with a name, a value, a unit, and a source in each row, values with the style `Input`. One sheet with periods across and one formula per row, filled right with `copy`. A `Summary` first. Then `sheet_read` with `"check": true`, and with `inputs` to see whether the result moves as it should.

**Fill a formula down.**

```json
{"op": "set", "range": "Budget!E2", "value": "=C2-B2"}
{"op": "copy", "from": "Budget!E2", "to": "Budget!E3:E5"}
```

**Keep a log that people add to.** `add_table`, `validation` with a list for the columns that have fixed choices, and `freeze` for the header.

**Clean a messy export.** Read it with `"as": "json"`, decide for each column what it holds, and write the clean rows to a new sheet. Keep the raw sheet. Numbers stored as text and dates stored as text are the usual trouble: `"check": true` finds the numbers.

**Join two lists.** `=IFERROR(INDEX(Prices!B:B, MATCH(A2, Prices!A:A, 0)), "missing")`, filled down. Then count the missing ones and tell the user.

**Hundreds of changes.** Let a script write a JSON list of operations to a file, and pass it as `json_file`. [scripting.md](scripting.md) has whole examples, also for messy exports.

**A file made with openpyxl.** Open it with `sheet_edit`, `"operations": []`, and an `output`, so that every formula gets its value. Then `"check": true`, and `sheet_render`.

## When something fails

| You see | Do this |
| --- | --- |
| `#REF!` | The formula points to a cell or sheet that is gone. Read the formulas that used it. |
| `#NAME?` | A name or function is misspelled, or text lacks its quotation marks. |
| `#DIV/0!` | The divisor is empty or 0. Use `IF(B2=0, "", A2/B2)` where that can happen, and do not hide other errors with `IFERROR`. |
| `#VALUE!` | Text where a number is needed. `"as": "json"` shows which cell holds text. |
| `#SPILL!` | Cells below or beside the formula are in the way. Empty them or move the formula. |
| `####` in the picture | The column is too narrow: `{"op": "columns", "range": "Budget!B:B", "width": 14}`. |
| A cell cannot be written | It is inside of a merged range (write into its first cell), a pivot table (change its fields), or a protected sheet. |
| The file exists already | Pick another `output`, or `in_place` for a file that you made. |
| A formula kept its old value | This app cannot calculate it. The answer names it. Tell the user that Excel will do it. |
