# Templates for documents

Three finished Word documents with made-up content, and the scripts that build them. Start from one whenever the user wants a new document and has no template of their own.

Contents: [Choose](#choose) · [What each file is](#what-each-file-is) · [Build from a script](#build-your-document-from-a-script) · [Without Python](#without-python) · [A whole example](#a-whole-example) · [Content fields](#content-fields) · [Documents of your own](#documents-of-your-own)

## Choose

| Template | Use it for | Length |
| --- | --- | --- |
| `report` | Findings or results for readers who were not there: research, a review, a status of a program | 3 pages: title, summary with key figures, sections with a table and bars, sources |
| `memo` | One decision or one piece of news for people who know the topic | 1 page: to, from, about, the decision needed, background, options, recommendation, next steps |
| `proposal` | Winning work or money: an offer, a grant, a project | 3 pages: cover, short version, situation, approach, results, price, terms, lines to sign on |

For a letter, a contract, minutes, or a resume, use `doc_create` with Markdown or blocks. Those are short, and the look `classic` or `minimal` is enough.

Look at the finished document before you choose. Use the skill directory that stands at the top of this skill in place of `SKILL`:

`doc_render` with `{"file": "SKILL/templates/report.docx", "overview": true}`

When the user gives you a document of their company, follow that one instead: copy it, and change its text with `doc_edit`.

## What each file is

| File in `templates/` | What it is |
| --- | --- |
| `report.docx` | The finished document. Look at it, or edit a copy of it |
| `report.content.json` | All of its texts and numbers. Your version of this file is usually the only thing that you write |
| `report.py` | The script that makes blocks from the content |
| `report.tool.json` | What the script wrote: the whole input of `doc_create` |
| `doc_parts.py` | The parts that all scripts use: tables, key figures, bars, lines to sign on |

Never write into the folder of the skill. It is replaced with each update. Your files go into the user's folder.

## Build your document from a script

The scripts need Python 3 and nothing else.

1. **Write the content.** Read `report.content.json`, and write a file with the same fields and the user's content, such as `vans.content.json` in the user's folder.
2. **Run the script.** It checks that no field is missing.

   ```bash
   python3 "SKILL/templates/report.py" --content vans.content.json --output vans.json
   ```

3. **Make the document.**

   ```text
   doc_create {"json_file": "vans.json", "output": "vans.docx"}
   ```

4. **Look at every page.** Is a heading alone at the bottom of a page, or are only two lines on the last one? Shorten or move text in the content file, delete the document from your first try, and run steps 2 and 3 again. `doc_create` never writes over a file that is there.

   ```text
   doc_render {"file": "vans.docx", "pages": "1-3"}
   ```

5. **Change details** with `doc_edit`. Once you have edited the document by hand, do not build it again, since that would lose those edits.

Delete `vans.json` at the end.

## Without Python

- If `doc_create` lists `json_file`: copy `report.tool.json` into the user's folder, change its texts there, and pass it as `json_file`.
- Otherwise, edit a copy of the finished document. Read `SKILL/templates/report.docx` with `doc_read`, then pass it as `file` in `doc_edit`, with an `output` in the user's folder. Use `set_text` for paragraphs and headings, `set_cells` for tables, and `delete` for what you do not need.
- At the end, read the document once more. No text of the example may be left.

## A whole example

The user says: "I need something for my boss. We should move the newsletter to a new provider, the old one raises its price to 900 a month in May. I looked at two others, one is 400, one 550."

1. One decision, one reader who knows the topic: `memo`.
2. Put the decision first: "Please approve the move of the newsletter to provider B before 1 April." The reader can stop there and still act.
3. The options are a table: provider, price a month, what is good, what is bad. Three rows: stay, A, and B. The user gave only prices. Ask for the rest, or look at the files that they have. Never invent an advantage.
4. Recommendation: one option and two reasons. Next steps: who does what by when.
5. Build it, and check that it fits on one page. If not, cut the background first.
6. Say where the file is, and what you had to leave open.

## Content fields

The example files show every field. Texts may hold `**bold**` and `*italic*` words. In `body`, `background`, and the other parts with running text, a string is a paragraph, and an object is one of these:

| Object | What it makes |
| --- | --- |
| `{"heading": "Costs"}` | A heading of level 2 |
| `{"list": ["One", "Two"]}` | Bullets |
| `{"steps": ["First", "Then"]}` | A numbered list |
| `{"table": [["Item", "Cost"], ["Design", "$4,000"]], "widths": [3, 1], "numbers": [2], "total": true, "caption": "Table 1. Costs"}` | A table. `numbers` are the columns, from 1, that are aligned right. `total` makes the last row bold |
| `{"callout": "Decision needed", "text": "Approve the budget by Friday."}` | A box that stands out. At most one on a page |
| `{"quote": "We would not go back."}` | A quote |
| `{"bars": [{"label": "North", "value": 17}, {"label": "South", "value": 8}], "unit": "%", "caption": "Figure 1. Growth"}` | Bars with numbers, drawn with a table |

- `figures` are two to four key numbers with `value` and `label`. `page` is `letter` or `a4`. Ask for the country when you do not know it, or take `letter` for the United States and Canada, and `a4` elsewhere.
- `sign` of the proposal has one entry for each party: `who` and `name`.

## Documents of your own

Copy `doc_parts.py` next to a script of your own in the user's folder:

```python
from doc_parts import body, figures, heading, para, run


def build(c):
    """A page with figures and a few paragraphs."""
    blocks = [para(c["lead"], space_after=12), figures(c["figures"], "1F5F8B", "EEF4F8"), heading("What we found"), *body(c["findings"])]
    return {"look": "modern", "title": c["title"], "page": {"size": "a4"}, "footer": {"right": "Page {PAGE} of {NUMPAGES}"}, "blocks": blocks}


if __name__ == "__main__":
    run(build, __file__)
```

A library such as python-docx is fine too, when it is installed and you know it better. Then take sizes and distances from [design.md](design.md), and check the file with `doc_read` and `doc_render` in the same way.
