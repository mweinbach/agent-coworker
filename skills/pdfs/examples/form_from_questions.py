"""A form from a list of questions. The script puts each field in its place, so nothing has to be measured.

Columns of the CSV: section, name, label, kind (text, multiline, combo, radio, checkbox), options with | between them, required.

    python3 form_from_questions.py questions.csv --title "Your visit" --output visit.json
"""

import argparse
import csv
import json
import pathlib
import subprocess
import sys
import tempfile

parser = argparse.ArgumentParser(description="A form from a list of questions.")
parser.add_argument("csv")
parser.add_argument("--title", required=True)
parser.add_argument("--intro", default="Please fill in this form on your screen, save it, and send it back.")
parser.add_argument("--footer", help="A short line at the bottom, such as who asks. Without it, the title.")
parser.add_argument("--output", required=True, help="For doc_create. The fields go next to it, into NAME.fields.json.")
given = parser.parse_args()

sections, names = {}, set()
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    for row in csv.DictReader(file):
        if row["name"] in names:
            raise SystemExit(f"Two questions have the name {row['name']}.")
        names.add(row["name"])
        one = {"name": row["name"], "label": row["label"], "kind": row["kind"]}
        if row["options"]:
            one["options"] = row["options"].split("|")
        if row["kind"] in ("combo", "radio") and len(one.get("options", [])) < 2:
            raise SystemExit(f"{row['name']} needs at least two options.")
        if row["required"].strip().lower() in ("yes", "x"):
            one["required"] = True
        sections.setdefault(row["section"], []).append(one)

TEMPLATES = pathlib.Path(__file__).resolve().parent.parent / "templates"
content = json.loads((TEMPLATES / "form.content.json").read_text(encoding="utf-8"))
made = []
for number, (title, questions) in enumerate(sections.items(), 1):
    lines, pair = [], []
    for one in questions:
        if one["kind"] in ("text", "combo"):
            # Short answers stand two in a row.
            pair.append(one)
            if len(pair) == 2:
                lines.append(pair)
                pair = []
            continue
        if pair:
            lines.append(pair)
            pair = []
        lines.append([{**one, "height": 90}] if one["kind"] == "multiline" else one)
    if pair:
        lines.append(pair)
    made.append({"title": f"{number}. {title}", "fields": lines})
content.update({"title": given.title, "intro": given.intro, "footer": given.footer or given.title, "sections": made})

# form.py does the rest. It is the script of the template.
with tempfile.TemporaryDirectory() as folder:
    path = pathlib.Path(folder) / "content.json"
    path.write_text(json.dumps(content, ensure_ascii=False), encoding="utf-8")
    sys.exit(subprocess.run([sys.executable, TEMPLATES / "form.py", "--content", path, "--output", given.output]).returncode)
