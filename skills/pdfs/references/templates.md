# A form that people fill in, and other PDFs from templates

Contents: [Which template](#which-template) · [Build a form](#build-a-form) · [Without Python](#without-python) · [A whole example](#a-whole-example) · [Content fields](#content-fields) · [How a good form looks](#how-a-good-form-looks) · [Check](#check-before-you-hand-it-over)

## Which template

| You need | Start from |
| --- | --- |
| A form to fill in on the screen | `templates/form` of this skill, below |
| A report, memo, or offer as PDF | A template of the `documents` skill, then `office_to_pdf` |
| A handout or slides as PDF | A template of the `presentations` skill, then `office_to_pdf` |
| A budget or dashboard as PDF | A template of the `spreadsheets` skill, then `office_to_pdf` |
| Fields on a PDF that is there already | No template. Look at the page with `pdf_render`, and add fields with `pdf_forms` and `op` `add` |

| File in `templates/` | What it is |
| --- | --- |
| `form.pdf` | The finished form, a registration for a workshop, with 15 fields |
| `form.docx` | The page below the fields. The user can change its texts in Word |
| `form.content.json` | Title, sections, and fields. Your version of this file is usually the only thing that you write |
| `form.py` | The script that makes the page and works out the place of each field |
| `form.tool.json`, `form.fields.json` | What the script wrote: the input of `doc_create`, and the fields for `pdf_forms` |

Use the skill directory that stands at the top of this skill in place of `SKILL`. Look at the finished form with `pdf_render` and `{"file": "SKILL/templates/form.pdf"}`. Never write into the folder of the skill, since it is replaced with each update.

## Build a form

The script needs Python 3 and nothing else.

1. **Write the content.** Read `form.content.json`, and write a file with the user's questions, such as `signup.content.json`.
2. **Run the script.** It writes two files: the page, and next to it the fields.

   ```bash
   python3 "SKILL/templates/form.py" --content signup.content.json --output signup.json
   ```

3. **Make the page, the PDF, and the fields.** The places of the fields fit only the page from the same run.

   ```text
   doc_create {"json_file": "signup.json", "output": "signup.docx"}
   office_to_pdf {"file": "signup.docx", "output": "signup-page.pdf"}
   pdf_forms {"file": "signup-page.pdf", "op": "add", "json_file": "signup.fields.json", "output": "signup.pdf"}
   ```

4. **Look, and try it.** Fill in a copy with long answers, and draw it.

   ```text
   pdf_render {"file": "signup.pdf", "page": 1}
   pdf_forms {"file": "signup.pdf", "op": "list"}
   ```

5. When something has to change, change the content file, delete the files from your first try, and run all steps again. Do not move single fields by hand.

At the end, keep `signup.pdf`, and delete the others unless the user wants to change the form later.

## Without Python

- If `doc_create` and `pdf_forms` list `json_file`: copy `form.tool.json` and `form.fields.json` into the user's folder. Change labels in the first and `name`, `label`, and `options` in the second. Keep the number of rows and their `heights`, so that the places still fit.
- Otherwise, make the page with `doc_create`, turn it into a PDF, look at it with `pdf_render`, and add one field after another with `"op": "add"` and `field`. [operations.md](operations.md) has an example of each kind.

## A whole example

The user says: "I need a form for new suppliers: company, address, tax number, bank, and a contact. They have to confirm our terms."

1. Three sections: "1. Your company", "2. Payment", "3. Agreement".
2. Company and tax number go side by side, 8 and 4 units wide. The address is one field with several lines and a height of 56. The contact is three fields: name, email, phone.
3. Bank details: account holder, account number, and bank. Ask only for what the user needs to pay. Tell the user how the filled form should come back, since an email is not a safe way for bank details.
4. The agreement is a box to tick, with the exact name and date of the terms, which you ask the user for. Below it, name and date.
5. Required fields get `"required": true`. A star shows them, and the line at the top explains the star.
6. Build it, fill in a copy with a long name of a company, and look at it. Then hand over the empty form.

## Content fields

| Field | Meaning |
| --- | --- |
| `title`, `intro`, `footer` | The intro says what to do with the filled form, and by when. Two lines. For more, raise `intro_height` from 32 |
| `page` | `letter` or `a4` |
| `sections` | Each has a `title` and `fields` |
| `fields` | One field on a line, or a list of fields that stand side by side |
| `name` | The name in the file, unique, without spaces. Programs that read the form use it |
| `kind` | `text`, `multiline`, `combo` (a list to choose from), `checkbox`, or `radio` (one of two to four choices) |
| `width` | Of fields side by side, in units. The page has 12 |
| `height` | Of `multiline`, in points. 20 for each line of text, and 16 for the label |
| `options` | The choices of `combo` and `radio` |
| `required`, `max_len`, `value` | Must be filled in, most letters, and what stands there at first |

The script begins a new page when a section does not fit.

## How a good form looks

- Ask only for what somebody will use. Each field costs answers.
- Say at the top what the form is for, where it goes, and by when.
- Group fields into two to five sections, in the order in which people know the answers. Name and contact first.
- A label stands above its field and inside of the same box. It gives the form of the answer when there is one: "Date (YYYY-MM-DD)".
- The width of a field shows how long the answer is. A zip code is short, an address long.
- Use `radio` for two to four choices, `combo` for more, and a box to tick only for yes or no.
- Consent gets a box of its own, which is never ticked beforehand.
- Every field has a `label`. Screen readers read it aloud.

## Check before you hand it over

1. `pdf_forms` with `"op": "list"` shows every field, with the right kind, and the required ones.
2. Fill in a copy with the longest answers that you expect, and draw it. Nothing is cut off, and no text covers a label.
3. The order of the fields for the Tab key follows the page. `"op": "tab_order"` with `"order": "row"` sets it.
4. The form that you hand over is empty, and none of your tries is left in the folder.
