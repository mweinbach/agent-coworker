"""What changed between two versions of a document, as a table for a third one.

Both come from doc_read with save_to.

    python3 compare_versions.py old.data.json new.data.json --output compare_versions.json
"""

import argparse
import difflib
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from doc_parts import para, table

parser = argparse.ArgumentParser(description="What changed between two versions.")
parser.add_argument("old")
parser.add_argument("new")
parser.add_argument("--output", required=True)
given = parser.parse_args()


def lines(path):
    """Each paragraph, and each row of a table, with the heading above it."""
    out, section = [], "Beginning"
    for block in json.loads(pathlib.Path(path).read_text(encoding="utf-8"))["blocks"]:
        if block["type"] == "heading":
            section = block["text"]
        if block["type"] == "table":
            out += [(section, " | ".join(cell or "" for cell in row)) for row in block["rows"]]
        elif block.get("text", "").strip():
            out.append((section, block["text"].strip()))
    return out


old, new = lines(given.old), lines(given.new)
rows = [["Section", "Before", "After"]]
counts = {"changed": 0, "added": 0, "removed": 0}
for what, a, b, c, d in difflib.SequenceMatcher(None, [text for _, text in old], [text for _, text in new], autojunk=False).get_opcodes():
    if what == "equal":
        continue
    for place in range(max(b - a, d - c)):
        was = old[a + place] if a + place < b else None
        now = new[c + place] if c + place < d else None
        counts["changed" if was and now else "removed" if was else "added"] += 1
        rows.append([(now or was)[0], was[1] if was else "", now[1] if now else "(removed)"])

blocks = [para(f"**{counts['changed']}** passages changed, **{counts['added']}** are new, and **{counts['removed']}** are gone.")]
if len(rows) > 1:
    blocks.append({**table(rows, [1, 2, 2]), "keep_together": False})
made = {"look": "minimal", "title": "What changed", "page": {"orientation": "landscape"}, "blocks": blocks}
pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(rows) - 1} differences.")
