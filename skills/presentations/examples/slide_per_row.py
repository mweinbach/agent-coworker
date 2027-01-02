"""Copies one slide for each row of a CSV file, and fills the {{names}} on it.

Design the slide once, by hand or with slides_create, with {{name}} where a column of that name belongs.

    python3 slide_per_row.py customers.csv --slide s256 --output slide_per_row.json
"""

import argparse
import csv
import json
import pathlib

parser = argparse.ArgumentParser(description="One copy of a slide for each row.")
parser.add_argument("csv")
parser.add_argument("--slide", required=True, help="The id of the slide to copy, from slides_read.")
parser.add_argument("--output", required=True)
given = parser.parse_args()

with open(given.csv, newline="", encoding="utf-8-sig") as file:
    rows = list(csv.DictReader(file))

operations = []
# A copy goes right behind its original. From the last row to the first, they end up in the order of the file.
for number, row in reversed(list(enumerate(rows, 1))):
    ref = f"row{number}"
    operations.append({"op": "duplicate_slide", "slide": given.slide, "ref": ref})
    for column, value in row.items():
        operations.append({"op": "replace_text", "slide": ref, "find": "{{" + column + "}}", "replace": value, "notes": True})
# The slide with the {{names}} has done its work.
operations.append({"op": "delete_slide", "slides": [given.slide]})

pathlib.Path(given.output).write_text(json.dumps({"operations": operations}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(rows)} slides, {len(operations)} operations.")
