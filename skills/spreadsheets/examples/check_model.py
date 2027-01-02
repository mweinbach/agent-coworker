"""Reads the formulas of a workbook as a careful colleague would, and prints what to look at. It changes nothing.

The cells come from sheet_read with save_to, one range for each sheet.

    python3 check_model.py cells.json
"""

import argparse
import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import col

parser = argparse.ArgumentParser(description="What to look at in a workbook.")
parser.add_argument("cells", help="What sheet_read wrote with save_to.")
given = parser.parse_args()


def column(letters):
    number = 0
    for letter in letters:
        number = number * 26 + ord(letter) - 64
    return number


def shape(formula, at_column, at_row):
    """The formula as steps from its own cell. Formulas that were filled to the side or down have the same shape."""
    def step(found):
        if found[0].endswith("(") or found[5]:
            return found[0]
        fixed_column, letters, fixed_row, row = found[1], found[2], found[3], int(found[4])
        across = letters if fixed_column else f"[{column(letters) - at_column}]"
        down = row if fixed_row else f"[{row - at_row}]"
        return f"C{across}R{down}"
    return re.sub(r"(\$?)\b([A-Z]{1,3})(\$?)(\d+)\b(\()?", step, formula)


findings, formulas = [], 0
for block in json.loads(pathlib.Path(given.cells).read_text(encoding="utf-8"))["ranges"]:
    sheet, own = block["sheet"], block.get("formulas", {})
    formulas += len(own)
    letters, top = re.match(r"([A-Z]+)(\d+)", block["range"]).groups()
    left, top = column(letters), int(top)
    say = lambda place, text: findings.append(f"{sheet}!{place}: {text}")
    shapes = {}
    for place, formula in own.items():
        x, y = re.match(r"([A-Z]+)(\d+)", place).groups()
        shapes[(column(x), int(y))] = shape(formula, column(x), int(y))
        # Numbers inside a formula hide an assumption. 0, 1, 7, 12, 100, and years in DATE are fine.
        bare = re.sub(r'"[^"]*"|\'[^\']*\'|\[[^\]]*\]|\$?[A-Z]{1,3}\$?\d+|DATE\([^()]*\)', "", formula)
        hidden = [one for one in re.findall(r"(?<![\w.])\d+(?:\.\d+)?(?![\w.])", bare) if float(one) not in (0, 1, 2, 4, 6, 7, 12, 100, 1000)]
        if hidden:
            say(place, f"has {', '.join(hidden)} inside: {formula}")
    for r, row in enumerate(block["values"], top):
        for c, value in enumerate(row, left):
            place = f"{col(c)}{r}"
            if isinstance(value, str) and re.fullmatch(r"#[A-Z/0!?]+[!?A]?", value):
                say(place, f"shows {value}")
            if isinstance(value, str) and place not in own and re.fullmatch(r"\s*[-+$]?[\d,]+(\.\d+)?%?\s*", value):
                say(place, f"has the number {value!r} as text, so sums leave it out")
            # Between two cells with the same formula stands another one, or a typed number.
            for other, name in (((c - 1, r), (c + 1, r)), "its row"), (((c, r - 1), (c, r + 1)), "its column"):
                a, b = shapes.get(other[0]), shapes.get(other[1])
                if a and a == b and shapes.get((c, r)) != a and value is not None:
                    say(place, f"differs from both neighbors in {name}: {own.get(place, value)}")
print(f"{formulas} formulas.")
print("To look at:" if findings else "Nothing to look at.")
for one in dict.fromkeys(findings):
    print(f"  {one}")
