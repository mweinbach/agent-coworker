"""Turns a messy export into a clean table, and lists everything it was not sure about on a second sheet.

It trims names, reads dates and amounts in several notations, drops empty lines, totals, and exact doubles, and guesses nothing.

    python3 clean_export.py messy.csv --output clean_export.json
"""

import argparse
import csv
import datetime
import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import Book, at

parser = argparse.ArgumentParser(description="Cleans a messy export.")
parser.add_argument("csv")
parser.add_argument("--month-first", action="store_true", help="03/01/2027 is 1 March and not 3 January. Ask the user when it matters.")
parser.add_argument("--output", required=True)
given = parser.parse_args()

REGIONS = {"n": "North", "north": "North", "s": "South", "south": "South", "w": "West", "west": "West"}
DATES = ["%Y-%m-%d", "%m/%d/%Y" if given.month_first else "%d/%m/%Y", "%d %b %Y", "%d %B %Y", "%d.%m.%Y"]


def date(text):
    for form in DATES:
        try:
            return datetime.datetime.strptime(text, form).date().isoformat()
        except ValueError:
            pass
    return None


def amount(text):
    """1,200.50 and 1.200,50 and (45.00) as a number. The last of point and comma is the decimal sign, if one or two digits follow."""
    digits = re.sub(r"[^\d.,()-]", "", text)
    if not re.search(r"\d", digits):
        return None
    minus = digits.startswith(("(", "-"))
    digits = digits.strip("()-")
    found = re.search(r"[.,](\d{1,2})$", digits)
    whole = re.sub(r"[.,]", "", digits[: found.start()] if found else digits) or "0"
    value = float(f"{whole}.{found[1]}" if found else whole)
    return -value if minus else value


text = pathlib.Path(given.csv).read_text(encoding="utf-8-sig")
# The sign between the columns is the one that the first line has most.
sign = max(";,\t|", key=text.splitlines()[0].count)
lines = [[" ".join(cell.split()) for cell in row] for row in csv.reader(text.splitlines(), delimiter=sign, skipinitialspace=True)]

clean, doubts, seen = [], [], {}
for number, row in enumerate(lines[1:], 2):
    if not any(row) or row[0].lower().startswith("total"):
        continue
    if tuple(row) in seen:
        doubts.append([number, "The same as line " + str(seen[tuple(row)]) + ", left out", sign.join(row)])
        continue
    seen[tuple(row)] = number
    when, name, region, money, status = row
    made = [date(when), name.title() if name.islower() else name, REGIONS.get(region.lower().strip(".")), amount(money), status.capitalize()]
    for place, what in enumerate(("date", "customer", "region", "amount", "status")):
        if made[place] in (None, ""):
            doubts.append([number, f"The {what} is not clear, left empty", row[place]])
    clean.append(made)
clean.sort(key=lambda row: row[0] or "9999")

book = Book()
rows = [["Date", "Customer", "Region", "Amount", "Status", "Month"]]
# A calculated column as a formula, so that it also follows when somebody corrects a date.
rows += [[*row, f'=IF(A{r}="","",DATE(YEAR(A{r}),MONTH(A{r}),1))'] for r, row in enumerate(clean, 2)]
last = len(rows)
book.sheet("Data", rows, {"A": 12, "B": 26, "C": 10, "D": 13, "E": 10, "F": 11})
book.look("Data", f"A2:A{last}", number_format="yyyy-mm-dd", align="left")
book.look("Data", f"D2:D{last}", number_format="#,##0.00;[Red]-#,##0.00")
book.look("Data", f"F2:F{last}", number_format="mmm yyyy", align="left")
book.add("add_table", range=at("Data", f"A1:F{last}"), name="Payments", style="TableStyleLight9")
book.header("Data", "A1:F1")
book.printed("Data", "portrait")
book.add("freeze", sheet="Data", rows=1)
book.add("validation", range=at("Data", f"E2:E{last}"), type="list", list=["Open", "Paid"])
book.sheet("Questions", [["Line", "What happened", "In the file"], *doubts], {"A": 8, "B": 44, "C": 60})
book.header("Questions", "A1:C1")
book.look("Questions", "A1:A99", align="left")
book.printed("Questions")

pathlib.Path(given.output).write_text(json.dumps(book.arguments("Payments"), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(clean)} rows, {len(doubts)} questions. Tell the user about these:")
for doubt in doubts:
    print("  Line {}: {} ({})".format(*doubt))
