"""One slide with a chart for each group of a CSV file, and a summary in front.

Columns of the CSV: region, month, plan, actual.

    python3 slides_from_csv.py regions.csv --output slides_from_csv.json
"""

import argparse
import csv
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from slide_parts import LEFT, TOP, WIDTH, Deck

parser = argparse.ArgumentParser(description="One slide with a chart for each region.")
parser.add_argument("csv")
parser.add_argument("--output", required=True)
given = parser.parse_args()

# 1. Read the rows, and put those of a region together. The order of the file stays.
regions = {}
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    for row in csv.DictReader(file):
        regions.setdefault(row["region"], []).append((row["month"], float(row["plan"]), float(row["actual"])))

# 2. Work out what the slides say. A title is a sentence with the result in it.
results = []
for name, rows in regions.items():
    plan, actual = sum(row[1] for row in rows), sum(row[2] for row in rows)
    results.append({"name": name, "rows": rows, "plan": plan, "actual": actual, "gap": actual / plan - 1})
results.sort(key=lambda one: one["gap"], reverse=True)
behind = [one["name"] for one in results if one["gap"] < 0]

# 3. Build the deck.
deck = Deck(colors={"accent1": "#0F766E", "accent2": "#B4501E", "background2": "#F0F5F4"}, footer="Sales by region", title="Sales by region")
deck.slide("title", "Sales by region", subtitle=f"{results[0]['rows'][0][0]} to {results[0]['rows'][-1][0]}, in thousands of dollars")

page = deck.slide("title_only", f"{' and '.join(behind)} {'is' if len(behind) == 1 else 'are'} behind the plan" if behind else "All regions reached the plan")
rows = [["Region", "Plan", "Actual", "Difference"]]
rows += [[one["name"], f"{one['plan']:,.0f}", f"{one['actual']:,.0f}", f"{one['gap']:+.0%}"] for one in results]
bad = lambda row, column, text: {"bold": True, "color": "accent2"} if column == 4 and text.startswith("-") else None
page.table(LEFT, TOP + 8, WIDTH, rows, [3, 1, 1, 1], numbers=(2, 3, 4), size=18, row_height=46, look=bad)

for one in results:
    word = "above" if one["gap"] >= 0 else "below"
    page = deck.slide("title_only", f"{one['name']} is {abs(one['gap']):.0%} {word} the plan")
    months = [row[0] for row in one["rows"]]
    series = [{"name": "Plan", "values": [row[1] for row in one["rows"]]}, {"name": "Actual", "values": [row[2] for row in one["rows"]]}]
    spoken = ", ".join(f"{month} {actual:g} of {plan:g}" for month, plan, actual in one["rows"])
    page.chart(LEFT, TOP, WIDTH, 344, "column", months, series, f"{one['name']}, actual and plan: {spoken}.", strong=2)
    page.source(f"{pathlib.Path(given.csv).name}, thousands of dollars.")

# 4. Write the input of slides_create.
pathlib.Path(given.output).write_text(json.dumps(deck.arguments(), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(deck.slides)} slides from {sum(map(len, regions.values()))} rows.")
