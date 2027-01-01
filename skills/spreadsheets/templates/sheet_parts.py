"""Parts for building workbooks: sheets, looks, key figures, tables, charts, and print setup.

A build script returns the arguments of the tool sheet_create and calls run(). Only the Python standard library is needed.
"""

import argparse
import json
import pathlib
import sys

INK, QUIET, LINE, SOFT = "#1F2937", "#5B6472", "#D5DAE1", "#F3F5F8"
INPUT, INPUT_FILL = "#1D4ED8", "#FFF9E5"  # What people type is blue on light yellow.
GOOD, BAD = "#0B6B4F", "#B42318"


def col(number):
    """The letters of a column: 1 is A, 27 is AA."""
    out = ""
    while number:
        number, rest = divmod(number - 1, 26)
        out = chr(65 + rest) + out
    return out


def at(sheet, place):
    return f"'{sheet}'!{place}"


class Book:
    def __init__(self, color="#1F4E5F", font="Arial"):
        self.color, self.font, self.sheets, self.operations = color, font, [], []

    def add(self, op, **fields):
        self.operations.append({"op": op, **fields})

    def sheet(self, name, values=(), widths=None, gridlines=False, tab=None):
        """A new sheet with its values from A1 on. `widths` are in characters, by column letters such as "A" or "B:D"."""
        self.sheets.append({"name": name, "values": [list(row) for row in values]})
        if values:
            last = f"{col(max(len(row) for row in values) or 1)}{len(values)}"
            self.look(name, f"A1:{last}", font=self.font, size=10, color=INK, valign="center")
        for columns, width in (widths or {}).items():
            self.add("columns", columns=at(name, columns if ":" in columns else f"{columns}:{columns}"), width=width)
        self.add("sheet_view", sheet=name, gridlines=gridlines, **({"tab_color": tab} if tab else {}))
        return name

    def look(self, sheet, place, **looks):
        self.add("format", range=at(sheet, place), **looks)

    def title(self, sheet, place="A1", quiet=None):
        """A large title, and below it a quiet line. Both texts are among the values of the sheet."""
        self.look(sheet, place, bold=True, size=16, color=self.color)
        if quiet:
            self.look(sheet, quiet, color=QUIET, size=10)

    def header(self, sheet, place):
        self.look(sheet, place, bold=True, color="#FFFFFF", fill=self.color, valign="center", wrap=True)

    def body(self, sheet, place):
        """Thin lines between rows."""
        self.look(sheet, place, borders={"inside_horizontal": f"thin {LINE}", "bottom": f"thin {LINE}"})

    def total(self, sheet, place):
        self.look(sheet, place, bold=True, fill=SOFT, borders={"top": f"thin {self.color}"})

    def inputs(self, sheet, place):
        """Cells that people change."""
        self.look(sheet, place, color=INPUT, fill=INPUT_FILL)

    def figure(self, sheet, first, last, row, number_format):
        """A key figure over the columns `first` to `last`: its label in `row`, and its value in the row below."""
        for line, looks in ((row, {"size": 9, "color": QUIET}), (row + 1, {"size": 18, "bold": True, "color": self.color, "number_format": number_format})):
            self.add("merge", range=at(sheet, f"{first}{line}:{last}{line}"))
            self.look(sheet, f"{first}{line}:{last}{line}", fill=SOFT, align="left", indent=1, valign="center", **looks)
        self.add("rows", rows=at(sheet, f"{row}:{row}"), height=20)
        self.add("rows", rows=at(sheet, f"{row + 1}:{row + 1}"), height=30)

    def sign(self, sheet, place, low=0, good_above=True):
        """Red or green text, for values on either side of `low`."""
        for operator, good in ((">", good_above), ("<", not good_above)):
            self.add("conditional_format", range=at(sheet, place), rule={"type": "cell", "operator": operator, "value": low}, format={"color": GOOD if good else BAD})

    def chart(self, sheet, name, kind, title, place, categories, series, width=460, height=250, number_format=None, labels=False, colors=None, **more):
        """A calm chart. `series` is a list of (cell of the name, range of the values)."""
        shades = colors or [self.color, "#A9B4C2", "#D9822B", "#6B8F71"]
        self.add("add_chart", sheet=sheet, name=name, type=kind, title=title, categories=categories, at=place, width=width, height=height,
                 series=[{"name": text, "values": values, "color": shades[i % len(shades)]} for i, (text, values) in enumerate(series)],
                 legend="top" if len(series) > 1 else "none", labels=labels, **({"number_format": number_format} if number_format else {}), **more)
        self.part(sheet, name, "title", font={"size": 12, "bold": True, "color": INK})
        if kind != "doughnut":
            self.part(sheet, name, "x_axis", font={"size": 9, "color": QUIET}, line=LINE)
            if labels:
                self.part(sheet, name, "y_axis", hidden=True, gridlines=False)
            else:
                self.part(sheet, name, "y_axis", font={"size": 9, "color": QUIET}, line="none", **({"number_format": number_format} if number_format else {}))
                self.part(sheet, name, "y_gridlines", line="#E5E8EC", line_width=0.5)
        if kind in ("column", "bar"):
            self.part(sheet, name, "group", gap=60)

    def part(self, sheet, name, part, **looks):
        self.add("format_chart", sheet=sheet, name=name, part=part, **looks)

    def printed(self, sheet, orientation="landscape", repeat=None):
        self.add("page_setup", sheet=sheet, orientation=orientation, fit_width=1, fit_height=0, footer="&L&A&RPage &P of &N", **({"repeat_rows": repeat} if repeat else {}))

    def arguments(self, title):
        self.add("document_properties", title=title)
        self.add("sheet_view", sheet=self.sheets[0]["name"], active=True)
        return {"sheets": self.sheets, "operations": self.operations}


def run(build, script):
    """Reads the content, builds the workbook, and writes the arguments of sheet_create."""
    usual = pathlib.Path(script).with_suffix(".content.json")
    parser = argparse.ArgumentParser(description=(build.__doc__ or "").strip(), epilog="Then call sheet_create with json_file and output.")
    parser.add_argument("--content", default=usual, help=f"JSON with the texts and numbers. Without it, the example {usual.name}.")
    parser.add_argument("--output", required=True, help="The JSON file to write, for json_file of sheet_create.")
    given = parser.parse_args()
    content = json.loads(pathlib.Path(given.content).read_text(encoding="utf-8"))
    try:
        made = build(content)
    except KeyError as missing:
        sys.exit(f"{given.content} has no {missing}. Compare it with {usual}.")
    pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"{given.output}: {len(made['sheets'])} sheets, {len(made['operations'])} operations. Next: sheet_create with json_file and output.")
