"""One letter for each row of a CSV file, all in one document, each on a page of its own.

The letter is a text file with {{column}} where a value belongs. `#` is the subject, **two stars** are bold, an empty line
begins a new paragraph, and a single line break stays one, as in an address.

    python3 letters.py contacts.csv letter.md --output letters.json
"""

import argparse
import csv
import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from doc_parts import heading, para

parser = argparse.ArgumentParser(description="One letter for each row.")
parser.add_argument("csv")
parser.add_argument("letter")
parser.add_argument("--output", required=True)
given = parser.parse_args()

text = pathlib.Path(given.letter).read_text(encoding="utf-8").strip()
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    rows = list(csv.DictReader(file))
wanted = set(re.findall(r"\{\{(\w+)\}\}", text))
missing = wanted - set(rows[0])
if missing:
    raise SystemExit(f"The CSV has no column {', '.join(sorted(missing))}. It has: {', '.join(rows[0])}.")

blocks = []
for number, row in enumerate(rows, 1):
    empty = [name for name in sorted(wanted) if not row[name].strip()]
    if empty:
        raise SystemExit(f"Row {number} ({next(iter(row.values()))}) has no {', '.join(empty)}.")
    if blocks:
        blocks.append({"type": "page_break"})
    own = re.sub(r"\{\{(\w+)\}\}", lambda found: row[found[1]].strip(), text)
    for part in re.split(r"\n\s*\n", own):
        if part.startswith("# "):
            blocks.append(heading(part[2:], 2))
            continue
        lines = part.split("\n")
        for place, line in enumerate(lines):
            # The lines of an address stand close together.
            blocks.append(para(line, space_after=0 if place < len(lines) - 1 else 12))

made = {"look": "classic", "page": {"size": "letter"}, "blocks": blocks}
pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(rows)} letters.")
