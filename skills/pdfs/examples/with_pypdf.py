"""Puts many PDF files into one, with a bookmark for each and page numbers that go on. Uses the library pypdf.

Use it for a whole folder. For a few files, pdf_pages with insert_file does the same.

    python3 with_pypdf.py part-1.pdf part-2.pdf --output with_pypdf.pdf
"""

import argparse
import pathlib

from pypdf import PdfReader, PdfWriter

parser = argparse.ArgumentParser(description="Many PDF files in one.")
parser.add_argument("pdf", nargs="+")
parser.add_argument("--output", required=True)
given = parser.parse_args()
if pathlib.Path(given.output).exists():
    raise SystemExit(f"{given.output} exists already.")

writer = PdfWriter()
for name in given.pdf:
    reader = PdfReader(name)
    if reader.is_encrypted:
        raise SystemExit(f"{name} has a password. Ask the user to unlock it.")
    title = (reader.metadata.title if reader.metadata else None) or pathlib.Path(name).stem
    first = len(writer.pages)
    # append keeps links, form fields, and the bookmarks of the file below its own.
    writer.append(reader, outline_item=title)
    print(f"Pages {first + 1} to {len(writer.pages)}: {title}")
    if reader.get_fields():
        print("  It has form fields. Fields of the same name in two files share their value.")
writer.add_metadata({"/Title": pathlib.Path(given.output).stem})
with open(given.output, "wb") as file:
    writer.write(file)
print(f"{given.output}: {len(writer.pages)} pages. For page numbers, call pdf_pages with the operation number.")
