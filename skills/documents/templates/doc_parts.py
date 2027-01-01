"""Parts for building Word documents: text with bold words, lists, tables, key figures, bars, and lines to sign on.

A build script returns the arguments of the tool doc_create and calls run(). Only the Python standard library is needed.
"""

import argparse
import json
import pathlib
import re
import sys


def runs(text):
    """Text in which **words like these** are bold and *these* are italic."""
    out = []
    for part in re.split(r"(\*\*.+?\*\*|\*[^*\s][^*]*\*)", str(text)):
        if part.startswith("**") and len(part) > 4:
            out.append({"text": part[2:-2], "bold": True})
        elif part.startswith("*") and len(part) > 2:
            out.append({"text": part[1:-1], "italic": True})
        elif part:
            out.append({"text": part})
    return out


def heading(text, level=1):
    return {"type": "heading", "level": level, "text": text}


def para(text, **look):
    return {"type": "paragraph", "runs": runs(text), **({"paragraph_format": look} if look else {})}


def bullets(items, ordered=False):
    return {"type": "list", "ordered": ordered, **({"start": 1} if ordered else {}), "items": [{"runs": runs(one)} for one in items]}


def table(rows, widths, caption=None, numbers=(), total=False, border="BFC7D1"):
    """`widths` are shares, `numbers` the columns, from 1, that are aligned right. A total is bold, with a line above."""
    body = [list(row) for row in rows]
    for i, row in enumerate(body):
        for j, cell in enumerate(row):
            own = cell if isinstance(cell, dict) else {"runs": runs(cell)} if cell not in (None, "") else {"text": ""}
            if total and i == len(body) - 1:
                own = {**own, "text_format": {"bold": True}, "border": {"sides": ["top"], "style": "single", "color": border, "width": 1}}
            row[j] = own
    align = ["right" if i + 1 in numbers else "left" for i in range(len(widths))]
    return {"type": "table", "rows": body, "widths": widths, "column_align": align, "keep_together": len(body) < 12, **({"caption": caption} if caption else {})}


def figures(items, color, fill):
    """Two to four key figures side by side: `value` and `label`."""
    none = {"sides": ["top", "bottom", "left", "right"], "style": "none"}
    top = [{"text": one["value"], "fill": fill, "border": none, "padding": [10, 12, 0, 12], "text_format": {"size": 22, "bold": True, "color": color}} for one in items]
    low = [{"text": one["label"], "fill": fill, "border": none, "padding": [0, 12, 10, 12], "text_format": {"size": 9.5}} for one in items]
    return {"type": "table", "header": False, "banded": False, "keep_together": True, "rows": [top, low], "widths": [1] * len(items), "column_align": ["left"] * len(items)}


def bars(items, color, caption, unit="", steps=40):
    """A bar chart made of a table, since Word gets no charts here. `label` and `value` of each."""
    most = max(one["value"] for one in items)
    none = {"sides": ["top", "bottom", "left", "right"], "style": "none"}
    rows = []
    for one in items:
        length = max(1, round(one["value"] / most * steps))
        row = [{"text": one["label"], "border": none, "vertical_align": "center"}, {"text": "", "fill": one.get("color", color), "border": none, "column_span": length}]
        rest = steps + 6 - length
        row.append({"text": f"{one['value']:g}{unit}", "border": none, "vertical_align": "center", "column_span": rest})
        rows.append(row)
        rows.append([{"text": "", "border": none, "column_span": steps + 7, "padding": 0, "text_format": {"size": 3}}])
    return {"type": "table", "header": False, "banded": False, "keep_together": True, "rows": rows[:-1], "widths": [14] + [1] * (steps + 6), "caption": caption}


def signatures(names):
    """Lines to sign on, side by side. `who` is the party, and `name` the person."""
    line = {"sides": ["bottom"], "style": "single", "color": "404040", "width": 0.75}
    none = {"sides": ["top", "bottom", "left", "right"], "style": "none"}
    rows = [[], [], []]
    for i, one in enumerate(names):
        if i:
            for row in rows:
                row.append({"text": "", "border": none})
        rows[0].append({"text": one["who"], "border": none, "text_format": {"bold": True}})
        rows[1].append({"text": "", "border": line, "padding": [30, 0, 2, 0]})
        rows[2].append({"text": f"{one['name']}, date", "border": none, "text_format": {"size": 9}})
    return {"type": "table", "header": False, "banded": False, "keep_together": True, "rows": rows, "widths": [10, 1] * (len(names) - 1) + [10]}


def body(items, color="1F5F8B"):
    """Content as it stands in a content file. A string is a paragraph. An object has one of `heading`, `list`, `steps`,
    `table` (with `widths`), `callout` (with `text`), `quote`, or `bars` (with `caption`)."""
    out = []
    for one in items:
        if isinstance(one, str):
            out.append(para(one))
        elif "heading" in one:
            out.append(heading(one["heading"], 2))
        elif "list" in one:
            out.append(bullets(one["list"]))
        elif "steps" in one:
            out.append(bullets(one["steps"], ordered=True))
        elif "table" in one:
            out.append(table(one["table"], one["widths"], one.get("caption"), one.get("numbers", ()), one.get("total", False)))
        elif "callout" in one:
            out.append({"type": "callout", "title": one["callout"], "runs": runs(one["text"])})
        elif "quote" in one:
            out.append({"type": "quote", "text": one["quote"]})
        elif "bars" in one:
            out.append(bars(one["bars"], color, one["caption"], one.get("unit", "")))
        else:
            sys.exit(f"The content has an item that is not known: {json.dumps(one)[:120]}")
    return out


def run(build, script):
    """Reads the content, builds the document, and writes the arguments of doc_create."""
    usual = pathlib.Path(script).with_suffix(".content.json")
    parser = argparse.ArgumentParser(description=(build.__doc__ or "").strip(), epilog="Then call doc_create with json_file and output.")
    parser.add_argument("--content", default=usual, help=f"JSON with the texts and numbers. Without it, the example {usual.name}.")
    parser.add_argument("--output", required=True, help="The JSON file to write, for json_file of doc_create.")
    given = parser.parse_args()
    content = json.loads(pathlib.Path(given.content).read_text(encoding="utf-8"))
    try:
        made = build(content)
    except KeyError as missing:
        sys.exit(f"{given.content} has no {missing}. Compare it with {usual}.")
    pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"{given.output}: {len(made['blocks'])} blocks. Next: doc_create with json_file and output.")
