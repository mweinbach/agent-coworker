"""The lines of an invoice, out of the text of a PDF, as a workbook that checks itself.

The text comes from pdf_export with the format text and "text_mode": "layout", which keeps columns under each other.

    python3 lines_to_table.py invoice.txt --output lines_to_table.json
"""

import argparse
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="The lines of an invoice as a workbook.")
parser.add_argument("text", nargs="+")
parser.add_argument("--output", required=True)
given = parser.parse_args()

number = lambda text: float(re.sub(r"[^\d.-]", "", text))
MONEY = r"\$?-?[\d,]+\.\d\d"
# A text, a whole number, and two amounts. Spaces or tabs stand between them, and sometimes only one space.
LINE = re.compile(rf"^\s*(?P<item>\S.*?)\s+(?P<count>\d+)\s+(?P<price>{MONEY})\s+(?P<amount>{MONEY})\s*$")
TOTAL = re.compile(rf"^\s*Total\b.*?(?P<total>{MONEY})\s*$", re.IGNORECASE)
rows, totals, left = [], {}, []
for path in map(pathlib.Path, given.text):
    for line in path.read_text(encoding="utf-8").splitlines():
        if found := LINE.match(line):
            rows.append([path.stem, found["item"], int(found["count"]), number(found["price"]), number(found["amount"])])
        elif found := TOTAL.match(line):
            totals[path.stem] = number(found["total"])
        elif re.search(MONEY, line):
            left.append(f"{path.name}: {line.strip()}")
if not rows:
    raise SystemExit("No line fits the pattern LINE. Look at the text, and change the pattern.")

last = len(rows) + 1
lines = [["File", "Item", "Quantity", "Price", "Amount", "Difference"], *([*row, f"=ROUND(C{r}*D{r}-E{r},2)"] for r, row in enumerate(rows, 2))]
checks = [["File", "Sum of the lines", "Total on the invoice", "Difference"]]
checks += [[name, f"=SUMIFS(Lines!$E$2:$E${last},Lines!$A$2:$A${last},A{r})", total, f"=ROUND(B{r}-C{r},2)"] for r, (name, total) in enumerate(totals.items(), 2)]
made = {
    "sheets": [{"name": "Lines", "values": lines}, {"name": "Check", "values": checks}],
    "operations": [
        {"op": "add_table", "range": f"Lines!A1:F{last}", "name": "Lines", "style": "TableStyleMedium2"},
        {"op": "format", "range": f"Lines!D2:F{last}", "number_format": "$#,##0.00"},
        {"op": "columns", "columns": "Lines!A:F", "width": "auto"},
        {"op": "freeze", "sheet": "Lines", "rows": 1},
        {"op": "format", "range": "Check!A1:D1", "bold": True},
        {"op": "format", "range": f"Check!B2:D{len(checks)}", "number_format": "$#,##0.00"},
        {"op": "columns", "columns": "Check!A:D", "width": 20},
    ],
}
pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(rows)} lines from {len(given.text)} files.")
for name, total in totals.items():
    found = sum(row[4] for row in rows if row[0] == name)
    print(f"  {name}: lines {found:,.2f}, total {total:,.2f}" + ("" if abs(found - total) < 0.005 else "  <- these differ"))
for one in left:
    print(f"  Not used: {one}")
