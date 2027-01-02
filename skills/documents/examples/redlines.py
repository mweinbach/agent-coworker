"""Tracked changes from a list: each place gets the new words, and a comment with the reason at the first one.

Columns of the CSV: find, replace, reason. The blocks come from doc_read with save_to.

    python3 redlines.py report.data.json changes.csv --output redlines.json
"""

import argparse
import csv
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="Tracked changes from a list of words.")
parser.add_argument("blocks", help="What doc_read wrote with save_to.")
parser.add_argument("csv")
parser.add_argument("--output", required=True)
given = parser.parse_args()
blocks = json.loads(pathlib.Path(given.blocks).read_text(encoding="utf-8"))["blocks"]
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    changes = list(csv.DictReader(file))

operations = []
for change in changes:
    # Whole words only, with these capitals: "Depots" does not change "depots" or "Depotsource".
    places = [block for block in blocks if block.get("text") and re.search(rf"(?<!\w){re.escape(change['find'])}(?!\w)", block["text"])]
    if not places:
        print(f"Not in the document: {change['find']}")
        continue
    # The comment comes first, while its words are still there.
    operations.append({"op": "add_comment", "block": places[0]["id"], "find": change["find"], "text": change["reason"]})
    for block in places:
        operations.append({"op": "replace_text", "block": block["id"], "find": change["find"], "replace": change["replace"], "match_case": True, "whole_word": True})
    print(f"{change['find']} -> {change['replace']}: {len(places)} paragraphs")

made = {"track_changes": True, "author": "Review", "operations": operations}
pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
