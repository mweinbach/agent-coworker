"""Parts for building decks: a grid, cards, numbers, charts, tables, steps, and timelines.

A build script fills a Deck and calls run(). The result is a JSON file for the tool slides_create.
Only the Python standard library is needed. Lengths are points, and a slide is 960 by 540.
"""

import argparse
import json
import math
import pathlib
import sys

# The area below the title and above the footer. Everything on a slide stays inside of it. The title's box begins at 54, and its
# text at 61, so what stands below it begins at 61 too.
LEFT, TOP, WIDTH, BOTTOM = 61, 118, 838, 482
GAP = 20

# Sizes of text. Use these and no others, so that the slides look like one deck.
BIG, HEAD, BODY, SMALL = 40, 18, 16, 12

PANEL = "background2"
TALL = 1.36  # Lines of Noto Sans, which stands in for other fonts, against 1.2 of most.


def columns(count, left=LEFT, width=WIDTH, gap=GAP):
    """Equal columns as (x, width)."""
    own = (width - gap * (count - 1)) / count
    return [(round(left + i * (own + gap), 1), round(own, 1)) for i in range(count)]


def lines(text, width, size):
    """About how many lines a text takes. Letters are half as wide as they are high on average, or a little more."""
    return sum(max(1, math.ceil(len(part) * size * 0.53 / width)) for part in str(text).split("\n"))


def card_height(item, width, size=BODY):
    """How high a card has to be for its heading and body, also in a font with tall lines."""
    inner = width - 36
    height = 30 + lines(item["heading"], inner, (size + 2) * 1.06) * (size + 2) * TALL + 8
    body = item["body"]
    if isinstance(body, list):
        return height + sum(lines(one, inner - 22, size) * size * TALL + 6 for one in body)
    return height + lines(body, inner, size) * size * TALL


def para(text, **look):
    return {"text": text, "bullet": False, **look}


def points(items, size=BODY, after=8):
    """A bullet list for a text box. Placeholders make their own bullets."""
    return [{"text": item, "bullet": True, "size": size, "space_after": after} for item in items]


class Slide:
    def __init__(self, number, quiet, layout, title, notes, fields):
        self.number = number
        self.quiet = quiet
        self.entry = {"layout": layout, **fields}
        if title:
            self.entry["title"] = title
        if notes:
            self.entry["notes"] = notes
        self.names = 0

    def add(self, op, **fields):
        """Any operation that `add` of slides_create takes. Gives the ref of what it made."""
        if op.startswith("add_") and "ref" not in fields and op not in ("add_animation", "add_comment"):
            self.names += 1
            # A ref has to be unique in the whole deck.
            fields["ref"] = f"s{self.number}_{op[4:]}{self.names}"
        self.entry.setdefault("add", []).append({"op": op, **fields})
        return fields.get("ref")

    def text(self, x, y, width, text, size=BODY, height=None, **look):
        box = {"x": x, "y": y, "width": width, "text": text, "size": size, "margins": 0, **look}
        if height:
            box.update(height=height, autofit="none")
        return self.add("add_text_box", **box)

    def source(self, text):
        """Where the numbers come from, in the same place on every slide."""
        return self.text(LEFT, 470, 720, f"Source: {text}", size=SMALL, color=self.quiet, height=18)

    def panel(self, x, y, width, height, text="", fill=PANEL, **look):
        """A filled box. Its text belongs to it, so that both move together."""
        box = {"corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": BODY, **look}
        return self.add("add_shape", geometry="rounded_rectangle", x=x, y=y, width=width, height=height, text=text, fill=fill, **box)

    def card(self, x, y, width, height, heading, body, fill=PANEL, size=BODY, **look):
        """A heading with some text or a list below."""
        parts = [para(heading, bold=True, size=size + 2, space_after=8)]
        parts += points(body, size=size, after=6) if isinstance(body, list) else [para(body, size=size)]
        return self.panel(x, y, width, height, parts, fill=fill, **look)

    def cards(self, items, top=TOP + 8, height=None, size=BODY):
        """One to four cards side by side, as high as the longest text needs. Each item has `heading` and `body`."""
        height = height or max(card_height(item, columns(len(items))[0][1], size) for item in items) + 6
        return [self.card(x, top, width, height, item["heading"], item["body"], size=size) for (x, width), item in zip(columns(len(items)), items)]

    def numbers(self, items, top=TOP + 8):
        """Key numbers side by side: `value`, `label`, and if there is one `change` with `good` true or false."""
        height = 142 if any(item.get("change") for item in items) else 106
        for (x, width), item in zip(columns(len(items)), items):
            parts = [para(item["label"], size=14, color=self.quiet), para(item["value"], size=BIG, bold=True, color="text2", font="heading")]
            if item.get("change"):
                # A sign in the text says the same as the color.
                parts.append(para(item["change"], size=14, bold=True, color="accent1 darker 25%" if item.get("good", True) else "accent2 darker 25%"))
            self.panel(x, top, width, height, parts, margins=[18, 16, 12, 10])

    def chart(self, x, y, width, height, kind, categories, series, alt_text, strong=None, number_format=None, labels=True, axis=False, **more):
        """A calm chart. `strong` is the series or, with one series, the category (from 1) that the slide is about."""
        data = [{"name": one["name"], "values": one["values"], **({"x": one["x"]} if "x" in one else {})} for one in series]
        fields = {"type": kind, "series": data, "x": x, "y": y, "width": width, "height": height, "alt_text": alt_text, **more}
        if categories:
            fields["categories"] = categories
        if number_format:
            fields["number_format"] = number_format
        fields.setdefault("legend", "top" if len(series) > 1 else "none")
        own = self.add("add_chart", **fields)
        pale, loud = "accent6 lighter 40%", "accent1"
        for i in range(len(series)):
            color = loud if strong is None or len(series) == 1 or strong == i + 1 else pale
            if len(series) == 1 and strong:
                color = pale
            self.part(own, "series", series=i + 1, **({"fill": color} if kind in ("column", "bar", "area") else {"line": color, "line_width": 3}))
            if labels and kind in ("column", "bar") or labels and kind == "line" and (strong in (None, i + 1)):
                place = "above" if kind == "line" else "outside_end"
                self.part(own, "labels", series=i + 1, show=["value"], position="center" if more.get("stacked") else place, font={"size": 12, "color": "text1"})
        if len(series) == 1 and strong:
            self.part(own, "series", series=1, point=strong, fill=loud)
        if kind in ("column", "bar"):
            self.part(own, "group", gap=60)
        if kind in ("column", "bar", "line", "area", "scatter"):
            self.part(own, "x_axis", font={"size": 12, "color": "text1"})
            if labels and not axis:
                # Either labels or an axis with gridlines, never both.
                # The longest bar leaves room for its label.
                top = max(value or 0 for one in series for value in one["values"])
                room = {"max": round(top * 1.15, 6)} if top > 0 and not more.get("stacked") else {}
                self.part(own, "y_axis", hidden=True, gridlines=False, **room)
            else:
                self.part(own, "y_axis", line="none", font={"size": 12, "color": self.quiet})
                self.part(own, "y_gridlines", line="text1 lighter 80%", line_width=0.5)
        if fields["legend"] != "none":
            self.part(own, "legend", font={"size": 12, "color": "text1"})
        return own

    def reading(self, item, x=638, top=TOP + 12):
        """What a chart says, beside it."""
        return self.card(x, top, LEFT + WIDTH - x, card_height(item, LEFT + WIDTH - x) + 10, item["heading"], item["body"])

    def part(self, chart, part, **fields):
        return self.add("format_chart", shape=chart, part=part, **fields)

    def table(self, x, y, width, rows, widths, numbers=(), total=False, size=14, row_height=34, look=None):
        """`widths` are shares of the width, and `numbers` the columns, from 1, that are aligned right.
        `look(row, column, text)` gives the formats of one cell, such as {"bold": True}, or None."""
        share = width / sum(widths)
        cells = []
        for r, row in enumerate(rows, 1):
            line = []
            for c, text in enumerate(row, 1):
                own = {"text": str(text), "align": "right" if c in numbers else "left"}
                own.update((look(r, c, text) if look and r > 1 else None) or {})
                line.append(own)
            cells.append(line)
        return self.add(
            "add_table", x=x, y=y, width=width, height=row_height * len(rows), rows=cells, size=size, vertical_align="middle",
            column_widths=[round(w * share, 1) for w in widths], style="minimal", total_row=total,
        )

    def steps(self, items, top=TOP + 20, height=None, gap=44):
        """A process: numbered cards with arrows between them."""
        height = height or max(card_height(item, columns(len(items), gap=gap)[0][1]) for item in items) + 30
        made = [self.card(x, top, width, height, f"{i + 1}. {item['heading']}", item["body"]) for i, ((x, width), item) in enumerate(zip(columns(len(items), gap=gap), items))]
        for one, next_one in zip(made, made[1:]):
            self.add("add_line", from_shape=one, to_shape=next_one, end_arrow="triangle", color="accent1", thickness=2)
        return made


class Deck:
    def __init__(self, theme="clean", colors=None, fonts=None, footer=None, title=None, is_dark=False):
        # For sources and labels. It has to be readable on the color of the slides.
        self.quiet = "text2" if is_dark else "accent6 darker 25%"
        self.head = {"theme": theme, "title": title, "colors": colors, "fonts": fonts, "footer": footer}
        self.slides = []

    def slide(self, layout, title="", notes="", **fields):
        own = Slide(len(self.slides) + 1, self.quiet, layout, title, notes, fields)
        self.slides.append(own)
        return own

    def arguments(self):
        return {**{key: value for key, value in self.head.items() if value}, "slides": [one.entry for one in self.slides]}


def run(build, script):
    """Reads the content, builds the deck, and writes the arguments of slides_create."""
    usual = pathlib.Path(script).with_suffix(".content.json")
    parser = argparse.ArgumentParser(description=(build.__doc__ or "").strip(), epilog="Then call slides_create with json_file and output.")
    parser.add_argument("--content", default=usual, help=f"JSON with the texts and numbers. Without it, the example {usual.name}.")
    parser.add_argument("--output", required=True, help="The JSON file to write, for json_file of slides_create.")
    given = parser.parse_args()
    content = json.loads(pathlib.Path(given.content).read_text(encoding="utf-8"))
    try:
        deck = build(content)
    except KeyError as missing:
        sys.exit(f"{given.content} has no {missing}. Compare it with {usual}.")
    pathlib.Path(given.output).write_text(json.dumps(deck.arguments(), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"{given.output}: {len(deck.slides)} slides. Next: slides_create with json_file and output.")
