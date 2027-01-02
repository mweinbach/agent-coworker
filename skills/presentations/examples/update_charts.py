"""Puts new numbers into the charts of a deck that is there already. Colors, sizes, and places stay as they are.

The CSV says which chart gets which numbers: in `chart` stands a text from the title of its slide or from its description, in
`category` the label, and each further column is a series. The slides come from slides_read with save_to.

    python3 update_charts.py deck.data.json quarter.csv --output update_charts.json
"""

import argparse
import csv
import json
import pathlib

parser = argparse.ArgumentParser(description="New numbers for the charts of a deck.")
parser.add_argument("slides", help="What slides_read wrote with save_to.")
parser.add_argument("csv")
parser.add_argument("--output", required=True)
given = parser.parse_args()

slides = json.loads(pathlib.Path(given.slides).read_text(encoding="utf-8"))["slides"]
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    reader = csv.DictReader(file)
    names = [name for name in reader.fieldnames if name not in ("chart", "category")]
    tables = {}
    for row in reader:
        tables.setdefault(row["chart"], []).append(row)

operations = []
for wanted, rows in tables.items():
    found = []
    for slide in slides:
        title = next((shape.get("text", "") for shape in slide["shapes"] if shape.get("placeholder") in ("title", "ctrTitle")), "")
        for shape in slide["shapes"]:
            if shape["type"] == "chart" and wanted.lower() in f"{title} {shape.get('alt_text', '')}".lower():
                # Only a chart with the same series takes these numbers.
                if shape["data"][0][1:] == names:
                    found.append((slide, shape))
    if len(found) != 1:
        raise SystemExit(f"'{wanted}' fits {len(found)} charts with the series {', '.join(names)}. It has to fit one.")
    slide, shape = found[0]
    series = [{"name": name, "values": [float(row[name]) for row in rows]} for name in names]
    operations.append({"op": "set_chart_data", "slide": slide["slide"], "shape": shape["id"], "categories": [row["category"] for row in rows], "series": series})
    # The description for people who cannot see the chart has to follow.
    last = ", ".join(f"{name} {rows[-1][name]}" for name in names)
    operations.append({"op": "set_alt_text", "slide": slide["slide"], "shape": shape["id"], "text": f"{wanted} from {rows[0]['category']} to {rows[-1]['category']}. At the end: {last}."})
    print(f"Slide {slide['position']}: {len(rows)} categories. Was: {shape['data'][-1]}")

pathlib.Path(given.output).write_text(json.dumps({"operations": operations}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(tables)} charts. Check the titles of their slides, since the message may have changed.")
