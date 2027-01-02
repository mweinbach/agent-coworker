"""One certificate page for each row of a CSV file, drawn with the library reportlab.

Use it for pages where each thing has an exact place, such as badges, labels, and certificates. For text that flows, make a
document with doc_create and convert it with office_to_pdf.

    python3 with_reportlab.py people.csv --course "Online booking" --date "14 March 2027" --output with_reportlab.pdf
"""

import argparse
import csv
import pathlib

from reportlab.lib.colors import HexColor
from reportlab.lib.pagesizes import landscape, letter
from reportlab.pdfbase.pdfmetrics import stringWidth
from reportlab.pdfgen.canvas import Canvas

parser = argparse.ArgumentParser(description="One certificate for each person.")
parser.add_argument("csv")
parser.add_argument("--course", required=True)
parser.add_argument("--date", required=True)
parser.add_argument("--output", required=True)
given = parser.parse_args()
if pathlib.Path(given.output).exists():
    raise SystemExit(f"{given.output} exists already.")
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    names = [f"{row['first_name']} {row['last_name']}" for row in csv.DictReader(file)]

INK, GREEN, QUIET = HexColor("#1F2937"), HexColor("#0F766E"), HexColor("#5B6472")
width, height = landscape(letter)  # In points, and y counts from the bottom.
page = Canvas(given.output, pagesize=(width, height))
page.setTitle(f"Certificates: {given.course}")


def center(y, text, font, size, color, room=width - 200):
    """A line in the middle. A long name gets smaller until it fits."""
    while stringWidth(text, font, size) > room:
        size -= 1
    page.setFont(font, size)
    page.setFillColor(color)
    page.drawCentredString(width / 2, y, text)


for name in names:
    # The usual fonts know only Western letters. Others need a font file and pdfmetrics.registerFont.
    try:
        name.encode("cp1252")
    except UnicodeEncodeError:
        raise SystemExit(f"{name} has letters that Helvetica lacks. Register a font that has them.")
    page.setStrokeColor(GREEN)
    page.setLineWidth(2)
    page.roundRect(36, 36, width - 72, height - 72, 14)
    center(height - 150, "CERTIFICATE", "Helvetica-Bold", 16, GREEN)
    center(height - 250, name, "Helvetica-Bold", 44, INK)
    center(height - 300, "took part in the course", "Helvetica", 16, QUIET)
    center(height - 340, given.course, "Helvetica-Bold", 24, INK)
    for x, label in ((150, given.date), (width - 350, "Signature")):
        page.setLineWidth(0.75)
        page.setStrokeColor(QUIET)
        page.line(x, 110, x + 200, 110)
        page.setFont("Helvetica", 11)
        page.setFillColor(QUIET)
        page.drawCentredString(x + 100, 94, label)
    page.bookmarkPage(name)
    page.addOutlineEntry(name, name)
    page.showPage()
page.save()
print(f"{given.output}: {len(names)} pages. Look at them with pdf_render.")
