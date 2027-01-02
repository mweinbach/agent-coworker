"""One Word file for each row of a CSV file, with the library python-docx.

Use it when there are too many files for one call each, and the library is installed. It writes the .docx files itself.

    python3 with_python_docx.py contacts.csv --folder letters
"""

import argparse
import csv
import pathlib
import re

from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH
from docx.oxml import OxmlElement
from docx.oxml.ns import qn
from docx.shared import Pt, RGBColor

parser = argparse.ArgumentParser(description="One Word file for each row.")
parser.add_argument("csv")
parser.add_argument("--folder", required=True)
given = parser.parse_args()
folder = pathlib.Path(given.folder)
folder.mkdir(parents=True, exist_ok=True)


def page_number(paragraph):
    """The library has no page numbers, so the field is written by hand."""
    for kind, text in (("begin", None), (None, "PAGE"), ("end", None)):
        run = paragraph.add_run()._r
        part = OxmlElement("w:fldChar" if kind else "w:instrText")
        if kind:
            part.set(qn("w:fldCharType"), kind)
        else:
            part.text = text
        run.append(part)


with open(given.csv, newline="", encoding="utf-8-sig") as file:
    for row in csv.DictReader(file):
        document = Document()
        # Change the styles once. Then each paragraph follows.
        normal = document.styles["Normal"]
        normal.font.name, normal.font.size = "Arial", Pt(11)
        normal.paragraph_format.space_after = Pt(8)
        title = document.styles["Heading 1"]
        title.font.name, title.font.size, title.font.color.rgb = "Arial", Pt(16), RGBColor(0x1F, 0x5F, 0x8B)
        # The font of a heading comes from the theme until these are gone.
        for name in ("w:asciiTheme", "w:hAnsiTheme", "w:eastAsiaTheme", "w:cstheme"):
            title.element.rPr.rFonts.attrib.pop(qn(name), None)

        address = document.add_paragraph()
        for place, line in enumerate((row["name"], row["company"], row["street"], row["city"])):
            address.add_run(line).bold = place == 0
            if place < 3:
                address.add_run().add_break()
        document.add_heading(f"Your invoice of {row['amount']}", level=1)
        document.add_paragraph(f"Dear {row['name']},")
        text = document.add_paragraph("Please pay the invoice by ")
        text.add_run(row["due"]).bold = True
        text.add_run(".")

        table = document.add_table(rows=1, cols=2, style="Light List Accent 1")
        table.rows[0].cells[0].text, table.rows[0].cells[1].text = "Item", "Amount"
        cells = table.add_row().cells
        cells[0].text, cells[1].text = "Work in February", row["amount"]
        for line in table.rows:
            line.cells[1].paragraphs[0].alignment = WD_ALIGN_PARAGRAPH.RIGHT
        page_number(document.sections[0].footer.paragraphs[0])

        name = re.sub(r"[^\w-]+", "-", row["company"]).strip("-").lower()
        document.core_properties.title = f"Invoice for {row['company']}"
        document.save(folder / f"{name}.docx")
        print(folder / f"{name}.docx")
