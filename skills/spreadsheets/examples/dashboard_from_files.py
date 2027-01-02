"""Puts several CSV files into one table, and a summary with formulas and two charts in front of it.

The files need the same columns, in any order: date, region, product, units, price.

    python3 dashboard_from_files.py january.csv february.csv march.csv --output dashboard_from_files.json
"""

import argparse
import csv
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import Book, at, col

parser = argparse.ArgumentParser(description="One workbook from several files.")
parser.add_argument("csv", nargs="+")
parser.add_argument("--output", required=True)
given = parser.parse_args()

# 1. All rows in one list, with the file that each came from.
NAMES = ["date", "region", "product", "units", "price"]
data = []
for name in given.csv:
    with open(name, newline="", encoding="utf-8-sig") as file:
        reader = csv.DictReader(file)
        reader.fieldnames = [field.strip().lower() for field in reader.fieldnames]
        if set(NAMES) - set(reader.fieldnames):
            raise SystemExit(f"{name} has no column {', '.join(sorted(set(NAMES) - set(reader.fieldnames)))}.")
        data += [[row["date"], row["region"], row["product"], float(row["units"]), float(row["price"]), pathlib.Path(name).name] for row in reader]
data.sort()
regions, products = sorted({row[1] for row in data}), sorted({row[2] for row in data})
months = sorted({row[0][:7] for row in data})

# 2. The summary asks the table. So it stays right when rows are added or corrected.
book = Book("#0F5C63")
end = col(len(regions) + 1)
total = col(len(regions) + 2)
rows = [["Sales by month and region"], [f"From {len(given.csv)} files. All numbers here are formulas over the sheet Data."], [], ["Month", *regions, "Total"]]
first = 5
for number, month in enumerate(months):
    r = first + number
    rows.append([f"{month}-01", *(f'=SUMIFS(Sales[Amount],Sales[Region],{col(c)}$4,Sales[Date],">="&$A{r},Sales[Date],"<"&EDATE($A{r},1))' for c in range(2, len(regions) + 2)), f"=SUM(B{r}:{end}{r})"])
last = first + len(months) - 1
rows.append(["Total", *(f"=SUM({col(c)}{first}:{col(c)}{last})" for c in range(2, len(regions) + 3))])
head = last + 4
rows += [[], [], ["Product", "Units", "Amount", "Average price"]]
rows += [[product, f"=SUMIFS(Sales[Units],Sales[Product],A{r})", f"=SUMIFS(Sales[Amount],Sales[Product],A{r})", f"=IF(B{r}=0,0,C{r}/B{r})"] for r, product in enumerate(products, head + 1)]
foot = head + len(products)
rows += [[], ["Check: should be 0", "", f"={total}{last + 1}-SUM(C{head + 1}:C{foot})"]]

book.sheet("Summary", rows, {"A": 16, f"B:{total}": 13}, tab="#0F5C63")
book.title("Summary", "A1", "A2")
book.header("Summary", f"A4:{total}4")
book.look("Summary", f"B4:{total}4", align="right")
book.look("Summary", f"A{first}:A{last}", number_format="mmm yyyy", align="left")
book.look("Summary", f"B{first}:{total}{last + 1}", number_format="$#,##0")
book.body("Summary", f"A{first}:{total}{last}")
book.total("Summary", f"A{last + 1}:{total}{last + 1}")
book.header("Summary", f"A{head}:D{head}")
book.look("Summary", f"B{head}:D{head}", align="right")
book.look("Summary", f"C{head + 1}:C{foot + 2}", number_format="$#,##0")
book.look("Summary", f"D{head + 1}:D{foot}", number_format="$#,##0.00")
book.body("Summary", f"A{head + 1}:D{foot}")
beside = col(len(regions) + 4)
book.chart("Summary", "By month", "column", "Sales by month", f"{beside}4", at("Summary", f"A{first}:A{last}"), [(region, at("Summary", f"{col(c)}{first}:{col(c)}{last}")) for c, region in enumerate(regions, 2)], number_format="$#,##0")
book.chart("Summary", "By product", "bar", "Sales by product", f"{beside}24", at("Summary", f"A{head + 1}:A{foot}"), [("Amount", at("Summary", f"C{head + 1}:C{foot}"))], number_format="$#,##0", labels=True, height=200)
book.printed("Summary")

# 3. The data, with the amount as a formula in each row.
book.sheet("Data", [["Date", "Region", "Product", "Units", "Price", "File", "Amount"], *([*row, f"=D{r}*E{r}"] for r, row in enumerate(data, 2))], {"A:C": 12, "D:E": 10, "F": 16, "G": 12})
book.add("add_table", range=at("Data", f"A1:G{len(data) + 1}"), name="Sales", style="TableStyleLight9")
book.header("Data", "A1:G1")
book.look("Data", f"A2:A{len(data) + 1}", number_format="yyyy-mm-dd", align="left")
book.look("Data", f"E2:E{len(data) + 1}", number_format="$#,##0.00")
book.look("Data", f"G2:G{len(data) + 1}", number_format="$#,##0")
book.add("freeze", sheet="Data", rows=1)

pathlib.Path(given.output).write_text(json.dumps(book.arguments("Sales by month and region"), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(data)} rows from {len(given.csv)} files. Total {sum(row[3] * row[4] for row in data):,.0f}: compare it with the workbook.")
