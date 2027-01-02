"""Every table of a PDF as a CSV file, with the library pdfplumber.

Use it when the xlsx of pdf_export puts cells into the wrong columns, since here you can say what separates them.

    python3 with_pdfplumber.py table.pdf --folder tables
    python3 with_pdfplumber.py table.pdf --folder tables --page 1 --columns 72,235,330,440,541
"""

import argparse
import csv
import pathlib

import pdfplumber

parser = argparse.ArgumentParser(description="The tables of a PDF as CSV files.")
parser.add_argument("pdf")
parser.add_argument("--folder", required=True)
parser.add_argument("--page", type=int, help="Only this page.")
parser.add_argument("--columns", help="For a table without lines between its columns: where each one begins, and where the last ends, in points from the left.")
given = parser.parse_args()
folder = pathlib.Path(given.folder)
folder.mkdir(parents=True, exist_ok=True)

settings = {}  # Without settings, the drawn lines separate the cells.
if given.columns:
    settings = {"vertical_strategy": "explicit", "explicit_vertical_lines": [float(x) for x in given.columns.split(",")]}
count = 0
with pdfplumber.open(given.pdf) as document:
    for number, page in enumerate(document.pages, 1):
        if given.page and number != given.page:
            continue
        if not page.chars:
            print(f"Page {number} has no text. It is a picture: call pdf_document with the operation ocr first.")
            continue
        for table in page.extract_tables(settings):
            rows = [[" ".join((cell or "").split()) for cell in row] for row in table]
            rows = [row for row in rows if any(row)]
            if len(rows) < 2:
                continue
            count += 1
            path = folder / f"page-{number}-table-{count}.csv"
            with open(path, "w", newline="", encoding="utf-8") as file:
                csv.writer(file).writerows(rows)
            print(f"{path}: {len(rows)} rows, {len(rows[0])} columns. First row: {rows[0]}")
print(f"{count} tables." if count else "No tables. Render the page to see what separates the cells. Without lines between columns, pass --columns.")
