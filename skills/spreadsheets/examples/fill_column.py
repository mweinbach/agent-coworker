"""Writes one column of a workbook that is there already, from the texts in another, by rules in a CSV file.

The cells come from sheet_read with save_to. Only empty cells are filled, and everything else stays as it is.

    python3 fill_column.py cells.json rules.csv --look-in Text --write-to Category --output fill_column.json
"""

import argparse
import csv
import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import at, col

parser = argparse.ArgumentParser(description="Fills the empty cells of one column by rules.")
parser.add_argument("cells", help="What sheet_read wrote with save_to. The first row of the range has the names of the columns.")
parser.add_argument("rules", help="A CSV with the columns contains and category. The first rule that fits wins.")
parser.add_argument("--look-in", required=True)
parser.add_argument("--write-to", required=True)
parser.add_argument("--output", required=True)
given = parser.parse_args()

block = json.loads(pathlib.Path(given.cells).read_text(encoding="utf-8"))["ranges"][0]
with open(given.rules, newline="", encoding="utf-8-sig") as file:
    rules = [(row["contains"].lower(), row["category"]) for row in csv.DictReader(file)]
head = block["values"][0]
for name in (given.look_in, given.write_to):
    if name not in head:
        raise SystemExit(f"There is no column {name}. The columns are {', '.join(map(str, head))}.")
source, target = head.index(given.look_in), head.index(given.write_to)

# The place of the block on the sheet: B3:F90 begins in column 2 and row 3.
letters, top = re.match(r"([A-Z]+)(\d+)", block["range"]).groups()
number = 0
for letter in letters:
    number = number * 26 + ord(letter) - 64
column = col(number + target)

cells, unknown = {}, []
for r, row in enumerate(block["values"][1:], int(top) + 1):
    text = str(row[source] or "")
    if not text or row[target] not in (None, ""):
        continue
    found = next((category for word, category in rules if word in text.lower()), None)
    if found:
        cells[f"{column}{r}"] = found
    else:
        unknown.append(f"{r}: {text}")
if not cells:
    raise SystemExit("No cell to fill.")
operations = [{"op": "set", "sheet": block["sheet"], "cells": cells}]
pathlib.Path(given.output).write_text(json.dumps({"operations": operations}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(cells)} cells in {at(block['sheet'], column)}. No rule for {len(unknown)}:")
for one in unknown:
    print(f"  Row {one}")
