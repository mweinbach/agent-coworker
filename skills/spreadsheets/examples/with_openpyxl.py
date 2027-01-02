"""Changes a workbook with the library openpyxl: a new column of formulas, and a sheet with totals.

Use it when a change is easier to say in Python, and the library is installed. It writes a new .xlsx itself.

    python3 with_openpyxl.py sales.xlsx --sheet Data --output with_openpyxl.xlsx
"""

import argparse
import copy
import pathlib

import openpyxl
from openpyxl.styles import Alignment, Font, PatternFill
from openpyxl.utils import get_column_letter
from openpyxl.utils.cell import quote_sheetname

parser = argparse.ArgumentParser(description="Changes a workbook with openpyxl.")
parser.add_argument("file")
parser.add_argument("--sheet", required=True)
parser.add_argument("--output", required=True)
given = parser.parse_args()
if pathlib.Path(given.output).exists():
    raise SystemExit(f"{given.output} exists already.")

# Without data_only, so that formulas stay formulas. Macros would need keep_vba=True.
book = openpyxl.load_workbook(given.file)
# The library drops these without a word. Use sheet_edit for such files.
lost = [sheet.title for sheet in book if sheet._charts or sheet._images]
if lost:
    print(f"Charts and pictures on {', '.join(lost)} can change or go. Compare the pages afterwards.")

sheet = book[given.sheet]
head = {cell.value: cell.column for cell in sheet[1] if cell.value}
need = {"Region", "Amount"} - set(head)
if need:
    raise SystemExit(f"{given.sheet} has no column {', '.join(sorted(need))}. It has {', '.join(head)}.")
amount, region = (get_column_letter(head[name]) for name in ("Amount", "Region"))
last = sheet.max_row

# A new column beside the others. Its heading copies the looks of the one before.
new = sheet.max_column + 1
letter = get_column_letter(new)
before = sheet.cell(1, new - 1)
title = sheet.cell(1, new, "Share")
title.font, title.fill, title.alignment = copy.copy(before.font), copy.copy(before.fill), copy.copy(before.alignment)
for row in range(2, last + 1):
    cell = sheet.cell(row, new, f"={amount}{row}/SUM({amount}$2:{amount}${last})")
    cell.number_format, cell.font = "0.0%", copy.copy(sheet.cell(row, new - 1).font)
sheet.column_dimensions[letter].width = 10
# A table does not grow by itself.
for table in sheet.tables.values():
    print(f"{table.name} covers {table.ref}, so Share stands beside it.")

name = quote_sheetname(given.sheet)
totals = book.create_sheet("Regions", 0)
totals.append(["Region", "Amount", "Share"])
regions = sorted({sheet.cell(row, head["Region"]).value for row in range(2, last + 1)} - {None})
for row, one in enumerate(regions, 2):
    totals.append([one, f"=SUMIFS({name}!{amount}$2:{amount}${last},{name}!{region}$2:{region}${last},A{row})", f"=B{row}/SUM(B$2:B${len(regions) + 1})"])
    totals.cell(row, 2).number_format, totals.cell(row, 3).number_format = "$#,##0", "0%"
for cell in totals[1]:
    cell.font, cell.fill = Font(bold=True, color="FFFFFF"), PatternFill("solid", fgColor="1F4E5F")
    cell.alignment = Alignment(horizontal="left" if cell.column == 1 else "right")
for column, width in (("A", 16), ("B", 14), ("C", 10)):
    totals.column_dimensions[column].width = width
totals.freeze_panes = "A2"

book.save(given.output)
# The file has formulas and no results yet.
print(f"{given.output}: call sheet_read with check next. It works out the results and lists errors.")
