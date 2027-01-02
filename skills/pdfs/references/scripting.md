# Scripts for PDFs

How a small script and the tools work together, with the data that goes back and forth, and examples that you can run as they are. Everything needs only Python and its standard library, except where a library is named.

Contents: [When a script pays off](#when-a-script-pays-off) · [How it works](#how-it-works) · [Data out of a PDF](#data-out-of-a-pdf) · [Data into a PDF](#data-into-a-pdf) · [Examples](#examples) · [Short patterns](#short-patterns) · [With libraries](#with-libraries) · [When it goes wrong](#when-it-goes-wrong)

## When a script pays off

| The task | Do this |
| --- | --- |
| Rotate, delete, mark, stamp, redact, fill one form | Call the tool directly |
| The same form for many people | A script that writes the values, and one call for each |
| A form with many fields | A script that works out the places |
| Numbers out of invoices or statements | `pdf_export`, and then a script that checks the totals |
| What changed between two versions | `pdf_export` of both, and then a script |
| A hundred files into one | A library, if one is installed |
| A report as a PDF | No script for the PDF. Make a document, deck, or workbook, with the scripts of those skills, and convert it with `office_to_pdf` |

## How it works

The tools read and change the PDF, and the script only works on texts and JSON files between them. So restrictions and signatures of the author are respected, and every change is checked.

1. **Get the data out** with `pdf_export`, or with `pdf_forms`, `op` `list`, and `save_to`.
2. **Run the script.** It writes a new JSON file in the user's folder, or prints the calls to make.
3. **Call the tool** with `json_file`, or with what the script printed.
4. **Check** with `pdf_render`, and look at every page that changed.

`SKILL` stands for the skill directory. Write your own scripts and all files into the user's folder, never into the skill.

Here is the whole round once. The task: take over the answers from one filled form into another copy, without the signature.

```bash
cp SKILL/templates/form.pdf form.pdf
cp SKILL/examples/people.csv people.csv
```

```text
pdf_forms {"file": "form.pdf", "op": "fill", "values": {"first_name": "Ada", "last_name": "Example", "level": "Some", "vegetarian": true, "signature": "Ada Example"}, "output": "ada.pdf"}
pdf_forms {"file": "ada.pdf", "op": "list", "save_to": "ada.data.json"}
```

```python
# take_over.py
import json

fields = json.load(open("ada.data.json", encoding="utf-8"))["fields"]
values = {one["name"]: one["value"] for one in fields if one["value"] not in ("", False) and one["name"] not in ("signature", "date", "agree")}
json.dump({"values": values}, open("ada-again.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
print(values)
```

```bash
python3 take_over.py
```

```text
pdf_forms {"file": "form.pdf", "op": "fill", "json_file": "ada-again.json", "output": "ada-again.pdf"}
pdf_render {"file": "ada-again.pdf", "pages": "1", "dpi": 60}
```

## Data out of a PDF

| Call | What the script gets |
| --- | --- |
| `pdf_export` with `"format": "text", "text_mode": "layout"` | Lines as they stand on the page. Tabs or spaces are between columns. Best for invoices and statements |
| `pdf_export` with `"format": "text", "page_breaks": true` | Text in reading order. `"\f"` stands between pages, so `text.split("\f")` gives the pages |
| `pdf_export` with `"format": "xlsx"` | A workbook with the tables. Go on with `sheet_read` and `save_to` |
| `pdf_export` with `"format": "markdown"` | Headings, lists, and tables. Best for reading it yourself |
| `pdf_forms` with `"op": "list", "save_to": "..."` | All fields with their values |
| `pdf_find` with `"detail": "text"` | Each match with its page and place, for marks and areas to redact |

The list of fields looks like this:

```json
{"fields": [
  {"name": "first_name", "kind": "text", "value": "Ada", "widgets": [{"page": 1, "rect": [57, 164, 303, 184]}], "required": true, "label": "First name"},
  {"name": "country", "kind": "combo", "value": "", "options": [{"value": "Canada", "text": "Canada"}], "widgets": []},
  {"name": "level", "kind": "radio", "value": "Some", "widgets": [{"page": 1, "rect": [60, 349, 72, 361], "on": "None"}, {"page": 1, "rect": [228, 349, 240, 361], "on": "Some"}]},
  {"name": "vegetarian", "kind": "check", "value": true, "widgets": []}]}
```

- The choices of a list are in `options`. Radio buttons have theirs in `on` of each of the `widgets`.
- A page without text is a picture. Call `pdf_document` with `"op": "ocr"` first, and check numbers from it twice: a 3 and an 8 look alike.

## Data into a PDF

`pdf_forms` takes a `json_file` with two kinds of content:

```json
{"values": {"first_name": "Ada", "level": "Some", "vegetarian": true}}
```

```json
[{"name": "email", "label": "Email", "page": 1, "kind": "text", "rect": [60, 200, 300, 220], "required": true}]
```

- The first goes with `"op": "fill"`. A box to tick takes `true` or `false`, and everything else a text that is one of the choices.
- The second goes with `"op": "add"`. All fields come in or none does.
- A rectangle is left, top, right, bottom in points, from the top left corner of the page.

## Examples

Each script is in `SKILL/examples`, with its data next to it. Run the one that is closest with its own data first, and look at the result. Then copy it into the user's folder and change it.

| The user wants | Script |
| --- | --- |
| A filled form for each row of a list | [fill_many.py](../examples/fill_many.py) |
| A new form from a list of questions | [form_from_questions.py](../examples/form_from_questions.py) |
| The lines of invoices in a workbook | [lines_to_table.py](../examples/lines_to_table.py) |
| What changed between two versions | [compare_texts.py](../examples/compare_texts.py) |
| Many files in one, with bookmarks | [with_pypdf.py](../examples/with_pypdf.py), with a library |
| Tables that come out wrong in other ways | [with_pdfplumber.py](../examples/with_pdfplumber.py), with a library |
| Certificates, badges, or labels | [with_reportlab.py](../examples/with_reportlab.py), with a library |

### A filled form for each person

*"Fill this in for everyone on the list."* The columns of the CSV have the names of the fields. The script compares every value with the choices of the form, says what is still empty and required, and prints one call for each person.

```text
pdf_forms {"file": "form.pdf", "op": "list", "save_to": "form.data.json"}
```

```bash
python3 SKILL/examples/fill_many.py form.data.json people.csv --form form.pdf --name last_name --folder filled
```

```text
pdf_forms {"file": "form.pdf", "op": "fill", "json_file": "filled/example.values.json", "output": "filled/example.pdf"}
pdf_forms {"file": "form.pdf", "op": "fill", "json_file": "filled/sample.values.json", "output": "filled/sample.pdf"}
pdf_forms {"file": "form.pdf", "op": "fill", "json_file": "filled/muster.values.json", "output": "filled/muster.pdf"}
pdf_render {"file": "filled/example.pdf", "pages": "1", "dpi": 60}
```

Never fill in a signature, a consent, or a date for somebody. Leave them empty and say so. When the columns have other names, rename them at the top of a copy of the script: `row = {"first_name": row["Vorname"], ...}`.

### A form from a list of questions

*"Make a form with these questions."* The script sorts them into sections, puts short answers two in a row, and gives everything to the script of the form template, which works out each place.

```bash
python3 SKILL/examples/form_from_questions.py SKILL/examples/questions.csv --title "Your visit" --output visit.json
```

```text
doc_create {"json_file": "visit.json", "output": "visit.docx"}
office_to_pdf {"file": "visit.docx", "output": "visit-page.pdf"}
pdf_forms {"file": "visit-page.pdf", "op": "add", "json_file": "visit.fields.json", "output": "visit.pdf"}
pdf_render {"file": "visit.pdf", "pages": "1", "dpi": 60}
```

### The lines of an invoice in a workbook

*"Put these invoices into Excel."* One pattern describes a line: a text, a number of pieces, a price, an amount. The sheet Check adds up the lines and compares them with the total that is printed on the invoice.

```bash
cp SKILL/examples/invoice.txt invoice.txt
python3 SKILL/examples/lines_to_table.py invoice.txt --output invoice.json
```

```text
sheet_create {"json_file": "invoice.json", "output": "invoice.xlsx"}
```

`invoice.txt` stands in for what this call writes: `pdf_export` with `"op": "convert", "format": "text", "text_mode": "layout", "to": "invoice.txt"`. Look at the text first, and change the pattern `LINE` in a copy of the script until every line fits. The script prints each line with an amount that it did not use, so that nothing gets lost.

### What changed between two versions

*"Did they change anything in the contract?"* Export both, and let the script compare them word by word. Line breaks do not count, since they move with every small change.

```bash
python3 SKILL/examples/compare_texts.py invoice.txt invoice.txt
```

It prints places such as `Page 2: ... within [-30-] {+14+} days after ...`. Render both files too: a change in a picture, or text that became a picture, is not in the words.

## Short patterns

**The pages that mention something,** from a text with page breaks:

```python
# pages_with.py
import pathlib
import re
import sys

word = re.compile(sys.argv[2], re.IGNORECASE)
for number, text in enumerate(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").split("\f"), 1):
    for line in text.splitlines():
        if word.search(line):
            print(f"Page {number}: {line.strip()}")
```

```bash
python3 pages_with.py invoice.txt "chair|desk"
```

**A list of names to redact.** Write one pattern for all of them, and use it three times: to preview, to redact, and to check that nothing is left.

```python
# names_pattern.py
import csv
import json
import re

with open("people.csv", newline="", encoding="utf-8-sig") as file:
    people = list(csv.DictReader(file))
words = sorted({value for row in people for value in (row["email"], f"{row['first_name']} {row['last_name']}", row["last_name"])}, key=len, reverse=True)
pattern = r"\b(?:" + "|".join(re.escape(word) for word in words) + r")\b"
print(json.dumps({"file": "contract.pdf", "op": "preview", "query": pattern, "regex": True}, ensure_ascii=False))
```

```bash
python3 names_pattern.py
```

The longest names come first, so that a whole name is taken before its last part, and `\b` keeps "Sample" out of "Samples". A name can also stand in a picture, in the title of the file, or in a bookmark. Look at the pages, and at `pdf_document` with `info`.

**All answers of many filled forms in one table.** Call `pdf_forms` with `list` and `save_to` for each file, and then:

```python
# answers_to_csv.py
import csv
import glob
import json

rows = [{one["name"]: one["value"] for one in json.load(open(path, encoding="utf-8"))["fields"]} | {"file": path} for path in sorted(glob.glob("*.data.json"))]
with open("answers.csv", "w", newline="", encoding="utf-8") as file:
    table = csv.DictWriter(file, fieldnames=["file", *(name for name in rows[0] if name != "file")])
    table.writeheader()
    table.writerows(rows)
print(len(rows), "forms")
```

```bash
python3 answers_to_csv.py
```

## With libraries

These do not come with Python. Test for one with `python3 -c "import pypdf"`, and use the tools when it is missing.

**pypdf** for a whole folder. The script puts files together, with a bookmark for each:

```bash
python3 SKILL/examples/with_reportlab.py people.csv --course "Online booking" --date "14 March 2027" --output certificates.pdf
python3 SKILL/examples/with_pypdf.py certificates.pdf form.pdf --output together.pdf
```

```text
pdf_document {"file": "together.pdf", "op": "outline"}
pdf_render {"file": "certificates.pdf", "pages": "1", "dpi": 60}
```

**reportlab** for pages where each thing has an exact place, as in the certificates above. `y` counts from the bottom of the page there, and not from the top as in the tools. For text that flows, make a document and convert it.

**pdfplumber** for tables. Without `--columns` it uses the lines that are drawn. For a table without lines between its columns, say where they are, as `pdf_find` or a picture of the page shows:

```bash
cp SKILL/templates/form.pdf table.pdf
python3 SKILL/examples/with_pdfplumber.py table.pdf --folder tables
```

| Task | Tool | Library |
| --- | --- | --- |
| Two or three files into one | `pdf_pages` with `insert_file` | `PdfWriter().append(...)` |
| Take out pages | `pdf_pages` with `delete` | A loop with `writer.add_page(...)` |
| Fill a form | `pdf_forms` with `fill` | `writer.update_page_form_field_values(...)`, and some viewers then show empty fields. Use the tool |
| Redact | `pdf_redact` | None of these removes text for good. Use the tool |
| Text with its place | `pdf_find` with `"detail": "text"` | `page.extract_words()` |

## When it goes wrong

| You see | Do this |
| --- | --- |
| `... already exists. Pick a new path.` | Tools and `save_to` never write over a file. Use a new name |
| `... has to hold an object with a value for each field name` | For `fill`, the file is `{"values": {...}}` and not a list |
| `The form has no field ...` from the script | The CSV has other names than the form. The message lists the right ones |
| `Unknown form field kind` | `add` takes `text`, `multiline`, `checkbox`, `radio`, `combo`, and `list` |
| No line fits the pattern | Print `repr(line)` for one line. Tabs, two spaces, or a minus sign of another kind are the usual reasons |
| The text is empty or strange signs | The page is a picture, or its font hides the letters. Use `pdf_document` with `ocr` |
| `'save_to'` is not in the input of your tool | Call `pdf_forms` with `list`, and write its answer into a file yourself |
| No Python here | Write the JSON file yourself, with the same content, or call the tool directly |
