"""A chart of who reports to whom, drawn with boxes and lines that stay connected.

Columns of the CSV: name, role, manager. One person has no manager.

    python3 org_chart.py people.csv --output org_chart.json
"""

import argparse
import csv
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from slide_parts import LEFT, TOP, WIDTH, Deck, para

parser = argparse.ArgumentParser(description="Who reports to whom.")
parser.add_argument("csv")
parser.add_argument("--title", default="Who leads what")
parser.add_argument("--output", required=True)
given = parser.parse_args()

with open(given.csv, newline="", encoding="utf-8-sig") as file:
    people = list(csv.DictReader(file))
below = {}
for one in people:
    below.setdefault(one["manager"].strip(), []).append(one)
tops = below.get("", [])
if len(tops) != 1:
    raise SystemExit(f"One person has to be without a manager, and here are {len(tops)}.")
unknown = {one["manager"] for one in people} - {one["name"] for one in people} - {""}
if unknown:
    raise SystemExit(f"These managers are not in the list: {', '.join(sorted(unknown))}.")

# Each person without a team takes one column. A manager stands over the middle of the own team.
places, next_column = {}, 0


def place(one, level):
    global next_column
    team = below.get(one["name"], [])
    if team:
        spots = [place(member, level + 1) for member in team]
        middle = (spots[0] + spots[-1]) / 2
    else:
        middle = next_column
        next_column += 1
    places[one["name"]] = (middle, level)
    return middle


place(tops[0], 0)
levels = max(level for _, level in places.values()) + 1
step = WIDTH / next_column
width, height = min(190, step - 14), 64
if width < 110:
    raise SystemExit(f"{next_column} people side by side are too many for one slide. Make a slide for each team.")
drop = min(120, (350 - height) / max(1, levels - 1))

deck = Deck(title=given.title)
page = deck.slide("title_only", given.title)
boxes = {}
for one in people:
    column, level = places[one["name"]]
    top = level == 0
    text = [para(one["name"], bold=True, size=14, space_after=2), para(one["role"], size=12)]
    boxes[one["name"]] = page.panel(round(LEFT + (column + 0.5) * step - width / 2, 1), round(TOP + 6 + level * drop, 1), round(width, 1), height, text, fill="accent1" if top else "background2", color="background1" if top else "text1", align="center", vertical_align="middle", margins=6)
for one in people:
    if one["manager"]:
        page.add("add_line", from_shape=boxes[one["manager"]], to_shape=boxes[one["name"]], style="elbow", color="accent6", thickness=1.5)

pathlib.Path(given.output).write_text(json.dumps(deck.arguments(), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(people)} people on {levels} levels.")
