"""Fills a document of the user: {{fields}} in the text, and one row in a table for each entry of a list.

The table has one sample row with {{...}} in it. New rows get its looks, and then it goes. The blocks come from doc_read with
save_to, and the values from a JSON file with `fields` and `rows`.

    python3 fill_template.py offer.data.json offer.json --output fill_template.json
"""

import argparse
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="Fills the {{fields}} of a document.")
parser.add_argument("blocks", help="What doc_read wrote with save_to.")
parser.add_argument("values")
parser.add_argument("--output", required=True)
given = parser.parse_args()
blocks = json.loads(pathlib.Path(given.blocks).read_text(encoding="utf-8"))["blocks"]
values = json.loads(pathlib.Path(given.values).read_text(encoding="utf-8"))

MARK = re.compile(r"\{\{(\w+)\}\}")
operations, used = [], set()
for block in blocks:
    if block["type"] == "table":
        sample = next((number for number, row in enumerate(block["rows"], 1) if any(MARK.search(cell or "") for cell in row)), None)
        if sample is None:
            continue
        width = len(block["rows"][sample - 1])
        if any(len(row) != width for row in values["rows"]):
            raise SystemExit(f"Each row needs {width} values, as in: {block['rows'][sample - 1]}.")
        operations.append({"op": "insert_rows", "table": block["id"], "after_row": sample, "rows": values["rows"]})
        operations.append({"op": "delete_rows", "table": block["id"], "row": sample})
        continue
    for name in dict.fromkeys(MARK.findall(block["text"])):
        if name not in values["fields"]:
            raise SystemExit(f"There is no value for {{{{{name}}}}} in: {block['text'][:80]}")
        operations.append({"op": "replace_text", "block": block["id"], "find": "{{" + name + "}}", "replace": values["fields"][name]})
        used.add(name)
unused = set(values["fields"]) - used
if unused:
    print(f"Not in the document: {', '.join(sorted(unused))}. Headers and footers need an operation of their own.")

pathlib.Path(given.output).write_text(json.dumps({"operations": operations}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(used)} fields and {len(values['rows'])} rows.")
