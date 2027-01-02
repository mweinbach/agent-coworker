"""A schedule that colors its own weeks: change a start, a length, or the share that is done, and the bars follow.

Columns of the CSV: task, owner, start, days (working days), done (0 to 1).

    python3 gantt.py schedule.csv --output gantt.json
"""

import argparse
import csv
import datetime
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import Book, at, col

parser = argparse.ArgumentParser(description="A schedule with bars.")
parser.add_argument("csv")
parser.add_argument("--title", default="Schedule")
parser.add_argument("--output", required=True)
given = parser.parse_args()
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    tasks = list(csv.DictReader(file))

day = datetime.date.fromisoformat
start = min(day(one["start"]) for one in tasks)
start -= datetime.timedelta(days=start.weekday())  # The Monday of the first week.
longest = max(day(one["start"]) + datetime.timedelta(days=int(one["days"]) * 7 // 5 + 2) for one in tasks)
weeks = (longest - start).days // 7 + 2
first, last = 5, 4 + len(tasks)
left, right = col(7), col(6 + weeks)

rows = [[given.title], ["Yellow cells are for you. End and bars follow. Weekends do not count as working days."], [], ["Task", "Owner", "Start", "Working days", "End", "Done", start.isoformat(), *(f"={col(6 + w)}4+7" for w in range(1, weeks))]]
for r, one in enumerate(tasks, first):
    rows.append([one["task"], one["owner"], one["start"], int(one["days"]), f"=WORKDAY(C{r},D{r}-1)", float(one["done"])])

book = Book("#1F4E5F")
book.sheet(given.title, rows, {"A": 22, "B": 16, "C": 12, "D": 9, "E": 12, "F": 8, f"{left}:{right}": 5})
book.title(given.title, "A1", "A2")
book.header(given.title, f"A4:{right}4")
book.look(given.title, f"{left}4:{right}4", number_format="d mmm", size=8, align="center")
book.add("rows", rows=at(given.title, "4:4"), height=30)
book.look(given.title, f"C{first}:C{last}", number_format="d mmm yyyy", align="left")
book.look(given.title, f"E{first}:E{last}", number_format="d mmm yyyy", align="left")
book.look(given.title, f"D{first}:D{last}", align="center")
book.look(given.title, f"F{first}:F{last}", number_format="0%")
book.body(given.title, f"A{first}:{right}{last}")
book.inputs(given.title, f"A{first}:D{last}")
book.inputs(given.title, f"F{first}:F{last}")
book.add("validation", range=at(given.title, f"F{first}:F{last}"), type="decimal", operator="between", value=0, value2=1, error="A share from 0% to 100%.")
# One rule for the whole grid. $ keeps the columns of the task and the row of the weeks. The first rule that fits wins.
grid = at(given.title, f"{left}{first}:{right}{last}")
inside = f"AND({left}$4+6>=$C{first},{left}$4<=$E{first})"
book.add("conditional_format", range=grid, rule={"type": "formula", "formula": f"=AND({inside},{left}$4+4<=$C{first}+($E{first}-$C{first}+1)*$F{first})"}, format={"fill": "#1F4E5F"})
book.add("conditional_format", range=grid, rule={"type": "formula", "formula": f"={inside}"}, format={"fill": "#9DB8C1"})
book.add("freeze", sheet=given.title, rows=4, columns=1)
book.printed(given.title, repeat="4:4")

pathlib.Path(given.output).write_text(json.dumps(book.arguments(given.title), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(tasks)} tasks over {weeks} weeks.")
