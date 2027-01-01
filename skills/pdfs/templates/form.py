"""A form that people fill in on the screen: a page made with doc_create, and the fields that pdf_forms puts on it.

The whole page is one table whose rows have exact heights, so the place of each box is known without measuring.
Only the Python standard library is needed.
"""

import argparse
import json
import pathlib
import sys

PAPER = {"letter": (612, 792), "a4": (595.3, 841.9)}
MARGIN, UNITS = 54, 12  # The page is 12 units wide. A field of width 6 takes half of it.
INK, QUIET, COLOR, LINE, SOFT = "1F2937", "4B5563", "1F4E5F", "9AA5B1", "EEF3F5"
NONE = {"sides": ["top", "bottom", "left", "right"], "style": "none"}
BOX = {"sides": ["top", "bottom", "left", "right"], "style": "single", "color": LINE, "width": 0.75}


class Form:
    def __init__(self, paper):
        self.width, self.bottom = PAPER[paper][0] - 2 * MARGIN, PAPER[paper][1] - MARGIN - 14
        self.unit = self.width / UNITS
        self.page, self.y, self.rows, self.heights, self.fields = 1, MARGIN, [], [], []

    def row(self, height, cells):
        """One row. Each cell is (units, looks)."""
        used = sum(units for units, _ in cells)
        if used > UNITS:
            sys.exit(f"A row of fields is {used} units wide, and the page has {UNITS}.")
        if used < UNITS:
            cells = [*cells, (UNITS - used, {"text": "", "border": NONE})]
        self.rows.append([{"column_span": units, **looks} if units > 1 else looks for units, looks in cells])
        self.heights.append(height)
        self.y += height

    def space(self, height):
        self.row(height, [(UNITS, {"text": "", "border": NONE, "text_format": {"size": 2}})])

    def need(self, height):
        """Goes to the next page when this much does not fit on this one."""
        if self.y + height > self.bottom:
            if self.bottom - self.y > 1:
                self.space(self.bottom - self.y)
            self.page, self.y = self.page + 1, MARGIN

    def left(self, units):
        return MARGIN + units * self.unit

    def field(self, one, rect, **more):
        keep = {key: one[key] for key in ("required", "options", "value", "max_len", "scripts") if key in one}
        self.fields.append({"name": one["name"], "label": one["label"], "page": self.page, "kind": one["kind"], "rect": [round(x, 1) for x in rect], **keep, **more})

    def line(self, ones):
        """Fields side by side. Each box has its label at the top, and the field below it."""
        high = max(one.get("height", 36) for one in ones)
        self.need(high)
        at, cells = 0, []
        for one in ones:
            units = one.get("width", UNITS // len(ones))
            label = [{"text": one["label"]}, *([{"text": " *", "color": "B42318", "bold": True}] if one.get("required") else [])]
            cells.append((units, {"runs": label, "border": BOX, "padding": [3, 4, 0, 5], "vertical_align": "top", "text_format": {"size": 8, "color": QUIET}}))
            self.field(one, [self.left(at) + 3, self.y + 14, self.left(at + units) - 3, self.y + high - 2], look={"font_size": 11, "fill": "#F7FAFB", "border": "none"})
            at += units
        self.row(high, cells)

    def check(self, one):
        """A box to tick, with its text to the right."""
        high = one.get("height", 20)
        self.need(high)
        self.field(one, [MARGIN + 2, self.y + 4, MARGIN + 14, self.y + 16], look={"border": "#4B5563", "border_width": 1})
        self.row(high, [(UNITS, {"text": one["label"], "border": NONE, "padding": [4, 4, 0, 20], "vertical_align": "top", "text_format": {"size": 10, "color": INK}})])

    def choice(self, one):
        """One of two to four choices, next to each other."""
        names = one["options"]
        units = UNITS // len(names)
        self.need(38)
        edge = lambda *sides: {"sides": list(sides), "style": "single", "color": LINE, "width": 0.75}
        label = [{"text": one["label"]}, *([{"text": " *", "color": "B42318", "bold": True}] if one.get("required") else [])]
        self.row(15, [(UNITS, {"runs": label, "border": edge("top", "left", "right"), "padding": [3, 4, 0, 5], "vertical_align": "top", "text_format": {"size": 8, "color": QUIET}})])
        rest = {"name": one["name"], "label": one["label"], "page": self.page, "kind": "radio"}
        spots = [{"value": name, "page": self.page, "rect": [round(self.left(k * units) + 6, 1), self.y + 4, round(self.left(k * units) + 18, 1), self.y + 16]} for k, name in enumerate(names)]
        self.fields.append({**rest, "radio_options": spots, "look": {"border": "#4B5563", "border_width": 1}, **({"required": True} if one.get("required") else {})})
        sides = [["bottom", *(["left"] if k == 0 else []), *(["right"] if k == len(names) - 1 else [])] for k in range(len(names))]
        self.row(23, [(units, {"text": name, "border": edge(*sides[k]), "padding": [4, 4, 0, 24], "vertical_align": "top", "text_format": {"size": 10, "color": INK}}) for k, name in enumerate(names)])


def build(c):
    """A form to fill in: returns the arguments of doc_create, and the list of fields for pdf_forms."""
    paper = c.get("page", "letter")
    f = Form(paper)
    f.row(30, [(UNITS, {"text": c["title"], "border": NONE, "padding": 0, "vertical_align": "top", "text_format": {"size": 20, "bold": True, "color": COLOR}})])
    f.row(c.get("intro_height", 32), [(UNITS, {"text": c["intro"], "border": NONE, "padding": 0, "vertical_align": "top", "text_format": {"size": 10, "color": QUIET}})])
    for part in c["sections"]:
        f.need(12 + 22 + 38)
        f.space(12)
        f.row(22, [(UNITS, {"text": part["title"], "fill": SOFT, "border": NONE, "padding": [0, 4, 0, 5], "vertical_align": "center", "text_format": {"size": 11, "bold": True, "color": COLOR}})])
        for one in part["fields"]:
            if isinstance(one, list):
                f.line(one)
            elif one["kind"] == "checkbox":
                f.check(one)
            elif one["kind"] == "radio":
                f.choice(one)
            else:
                f.line([one])
    names = [one["name"] for one in f.fields]
    if len(set(names)) < len(names):
        sys.exit("Every field needs a name of its own.")
    table = {"type": "table", "header": False, "banded": False, "rows": f.rows, "heights": f.heights, "widths": [1] * UNITS}
    margins = {"margin_top": MARGIN, "margin_bottom": MARGIN - 14, "margin_left": MARGIN, "margin_right": MARGIN}
    return {"look": "minimal", "page": {"size": paper, **margins}, "footer": {"left": c["footer"], "right": "{PAGE} / {NUMPAGES}"}, "blocks": [table]}, f.fields


if __name__ == "__main__":
    usual = pathlib.Path(__file__).with_suffix(".content.json")
    parser = argparse.ArgumentParser(description=(build.__doc__ or "").strip())
    parser.add_argument("--content", default=usual, help=f"JSON with the texts and fields. Without it, the example {usual.name}.")
    parser.add_argument("--output", required=True, help="The JSON file to write for doc_create. The fields go next to it, into NAME.fields.json.")
    given = parser.parse_args()
    content = json.loads(pathlib.Path(given.content).read_text(encoding="utf-8"))
    try:
        page, fields = build(content)
    except KeyError as missing:
        sys.exit(f"{given.content} has no {missing}. Compare it with {usual}.")
    output = pathlib.Path(given.output)
    beside = output.with_name(output.name.split(".")[0] + ".fields.json")
    output.write_text(json.dumps(page, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    beside.write_text(json.dumps(fields, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"{output} and {beside}: {len(fields)} fields. Next: doc_create with {output.name}, office_to_pdf, and pdf_forms with op add and {beside.name}.")
