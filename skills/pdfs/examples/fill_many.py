"""Values for one filled copy of a form for each row of a CSV file, checked against the fields that the form has.

The fields come from pdf_forms with the operation list and save_to. Columns have the names of fields.

    python3 fill_many.py form.data.json people.csv --form form.pdf --name last_name --folder filled
"""

import argparse
import csv
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="Values for many filled copies of a form.")
parser.add_argument("fields", help="What pdf_forms wrote with the operation list and save_to.")
parser.add_argument("csv")
parser.add_argument("--form", required=True)
parser.add_argument("--name", required=True, help="The column that names the files.")
parser.add_argument("--folder", required=True)
given = parser.parse_args()

fields = {one["name"]: one for one in json.loads(pathlib.Path(given.fields).read_text(encoding="utf-8"))["fields"]}
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    rows = list(csv.DictReader(file))
strange = [name for name in rows[0] if name not in fields and name != given.name]
if strange:
    raise SystemExit(f"The form has no field {', '.join(strange)}. It has: {', '.join(fields)}.")
folder = pathlib.Path(given.folder)
folder.mkdir(parents=True, exist_ok=True)

YES, NO = ("yes", "x", "true", "1"), ("no", "false", "0")
calls, names = [], set()
for number, row in enumerate(rows, 1):
    values = {}
    for name, text in row.items():
        text = (text or "").strip()
        if name not in fields or not text:
            continue
        one = fields[name]
        if one["kind"] == "check":
            if text.lower() not in YES + NO:
                raise SystemExit(f"Row {number}: {name} is a box to tick, and {text!r} is neither yes nor no.")
            values[name] = text.lower() in YES
        else:
            # A list has its choices in options. With radio buttons, each button has its own.
            choices = [choice["value"] for choice in one.get("options", [])] or [button["on"] for button in one["widgets"] if one["kind"] == "radio"]
            if choices and text not in choices:
                raise SystemExit(f"Row {number}: {name} has no choice {text!r}. It has: {', '.join(choices)}.")
            values[name] = text
    # Nothing is invented: an empty field that the form needs is for the user.
    missing = [name for name, one in fields.items() if one.get("required") and name not in values]
    stem = re.sub(r"[^\w-]+", "-", row[given.name]).strip("-").lower() or f"row-{number}"
    if stem in names:
        stem = f"{stem}-{number}"
    names.add(stem)
    path = folder / f"{stem}.values.json"
    path.write_text(json.dumps({"values": values}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    calls.append({"file": given.form, "op": "fill", "json_file": str(path), "output": str(folder / f"{stem}.pdf")})
    if missing:
        print(f"{stem}: still empty and required: {', '.join(missing)}")

print(f"{len(calls)} files of values. Now call pdf_forms once for each:")
for call in calls:
    print(f"  pdf_forms {json.dumps(call, ensure_ascii=False)}")
