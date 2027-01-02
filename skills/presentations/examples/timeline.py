"""A timeline with real dates: one bar for each task, and one column for each month.

Columns of the CSV: task, start, end, owner, important. Dates are YYYY-MM-DD.

    python3 timeline.py tasks.csv --title "The pilot starts in May" --output timeline.json
"""

import argparse
import csv
import datetime
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from slide_parts import LEFT, TOP, WIDTH, Deck

parser = argparse.ArgumentParser(description="A timeline from a list of tasks.")
parser.add_argument("csv")
parser.add_argument("--title", default="Timeline")
parser.add_argument("--output", required=True)
given = parser.parse_args()

day = datetime.date.fromisoformat
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    tasks = [{**row, "start": day(row["start"]), "end": day(row["end"])} for row in csv.DictReader(file)]
wrong = [one["task"] for one in tasks if one["end"] < one["start"]]
if wrong:
    raise SystemExit(f"These end before they start: {', '.join(wrong)}.")
if len(tasks) > 12:
    raise SystemExit(f"{len(tasks)} tasks are too many for one slide. Put them into groups.")

# The months from the first start to the last end, each with its first day.
months = [min(one["start"] for one in tasks).replace(day=1)]
last = max(one["end"] for one in tasks)
after = lambda date: (date.replace(day=28) + datetime.timedelta(days=5)).replace(day=1)
while after(months[-1]) <= last:
    months.append(after(months[-1]))
begin, finish = months[0], after(months[-1])

names = 180  # Width of the column with the names.
scale = (WIDTH - names) / (finish - begin).days
across = lambda date: round(LEFT + names + (date - begin).days * scale, 1)
row = min(44, 320 / len(tasks))

deck = Deck(title=given.title)
page = deck.slide("title_only", given.title)
for number, month in enumerate(months):
    x, width = across(month), round(across(after(month)) - across(month), 1)
    if number % 2 == 0:
        page.add("add_shape", geometry="rectangle", x=x, y=TOP + 4, width=width, height=round(26 + row * len(tasks), 1), fill="background2", line="none")
    page.text(x, TOP + 8, width, f"{month:%b}" if len(months) > 8 else f"{month:%B}", size=12, height=18, bold=True, align="center")
for number, one in enumerate(tasks):
    y = round(TOP + 30 + number * row, 1)
    page.text(LEFT, y, names - 10, one["task"], size=14, height=round(row, 1), vertical_align="middle")
    # The last day counts in full.
    x, width = across(one["start"]), round(across(one["end"] + datetime.timedelta(days=1)) - across(one["start"]), 1)
    strong = one["important"].strip().lower() in ("yes", "x", "1", "true")
    page.add("add_shape", geometry="rounded_rectangle", x=x, y=round(y + 6, 1), width=width, height=round(row - 12, 1), corner_radius=5, fill="accent1" if strong else "accent6 lighter 60%", color="background1" if strong else "text1", line="none", text=one["owner"] if width > 100 else "", size=12, margins=4, alt_text=f"{one['task']}, {one['owner']}: {one['start']:%d %b} to {one['end']:%d %b}")

pathlib.Path(given.output).write_text(json.dumps(deck.arguments(), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(tasks)} tasks in {len(months)} months.")
