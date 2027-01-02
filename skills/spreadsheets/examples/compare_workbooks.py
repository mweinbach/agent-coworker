"""What changed between two versions of a table: new rows, rows that are gone, and each cell with its old and new value.

Both come from sheet_read with save_to, over the same columns. A key column tells which rows belong together.

    python3 compare_workbooks.py old.json new.json --key Invoice --output compare_workbooks.json
"""

import argparse
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import Book

parser = argparse.ArgumentParser(description="What changed between two tables.")
parser.add_argument("old")
parser.add_argument("new")
parser.add_argument("--key", required=True)
parser.add_argument("--output", required=True)
given = parser.parse_args()


def table(path):
    values = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))["ranges"][0]["values"]
    head = values[0]
    if given.key not in head:
        raise SystemExit(f"{path} has no column {given.key}. It has {', '.join(map(str, head))}.")
    rows = {}
    for row in values[1:]:
        one = dict(zip(head, row))
        if one[given.key] in (None, ""):
            continue
        if one[given.key] in rows:
            raise SystemExit(f"{path} has {one[given.key]} twice, so {given.key} is not a key.")
        rows[one[given.key]] = one
    return head, rows


def same(a, b):
    """Numbers that differ only by rounding are the same."""
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(a - b) < 0.005
    return (a if a is not None else "") == (b if b is not None else "")


(head, old), (names, new) = table(given.old), table(given.new)
found = [[given.key, "What", "Column", "Before", "After", "Difference"]]
for key, row in new.items():
    if key not in old:
        found.append([key, "New", "", "", ", ".join(str(value) for name, value in row.items() if name != given.key and value is not None), ""])
        continue
    for name in names:
        if name in head and not same(old[key][name], row[name]):
            r = len(found) + 1
            count = all(isinstance(value, (int, float)) for value in (old[key][name], row[name]))
            found.append([key, "Changed", name, old[key][name], row[name], f"=E{r}-D{r}" if count else ""])
for key, row in old.items():
    if key not in new:
        found.append([key, "Gone", "", ", ".join(str(value) for name, value in row.items() if name != given.key and value is not None), "", ""])

book = Book("#4A3B6B")
last = len(found)
book.sheet("Changes", found, {"A": 22, "B": 11, "C": 16, "D:E": 30, "F": 13})
book.header("Changes", "A1:F1")
if last > 1:
    book.body("Changes", f"A2:F{last}")
    book.look("Changes", f"D2:F{last}", align="left", wrap=True)
    book.look("Changes", f"F2:F{last}", number_format="+#,##0.00;-#,##0.00;0")
    book.add("auto_filter", range=f"Changes!A1:F{last}")
book.add("freeze", sheet="Changes", rows=1)
book.printed("Changes")
pathlib.Path(given.output).write_text(json.dumps(book.arguments("Changes"), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
count = lambda what: sum(row[1] == what for row in found)
print(f"{given.output}: {count('Changed')} cells changed, {count('New')} rows are new, {count('Gone')} are gone.")
only = set(head) ^ set(names)
if only:
    print(f"Columns that only one of them has: {', '.join(map(str, sorted(only)))}.")
