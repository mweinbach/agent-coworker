"""A model over several years with scenarios: one cell chooses the scenario, and every number follows.

The JSON file has the drivers, each with one value for each scenario.

    python3 scenario_model.py drivers.json --output scenario_model.json
"""

import argparse
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from sheet_parts import Book, at, col

parser = argparse.ArgumentParser(description="A model with scenarios.")
parser.add_argument("drivers")
parser.add_argument("--output", required=True)
given = parser.parse_args()
c = json.loads(pathlib.Path(given.drivers).read_text(encoding="utf-8"))
scenarios, drivers, years = c["scenarios"], c["drivers"], c["years"]
if c["chosen"] not in scenarios:
    raise SystemExit(f"'{c['chosen']}' is not one of {', '.join(scenarios)}.")

book = Book("#3B3486")
# Drivers: what the chosen scenario says stands in column B, and the model looks only there.
ends = col(2 + len(scenarios))
rows = [["Drivers"], ["Scenario", c["chosen"], "Choose one here. The yellow cells are assumptions."], [], ["", "In use", *scenarios]]
where = {}
for r, one in enumerate(drivers, 5):
    where[one["name"]] = f"Drivers!$B${r}"
    rows.append([one["name"], f"=INDEX(C{r}:{ends}{r},MATCH($B$2,$C$4:${ends}$4,0))", *one["values"]])
bottom = 4 + len(drivers)

d = lambda name: where[name]
last = col(1 + years)
model = [[c["title"]], [f'="Scenario: "&Drivers!B2'], [], ["", *(c["first_year"] + y for y in range(years))]]
lines = [  # Name, formula of the first year, formula of the later years, looks. {x} is this column, and {p} the one before.
    ("Customers at the start", f"={d('Customers at the start')}", "={p}8", "#,##0"),
    ("New customers", f"={d('New customers, first year')}", f"={{p}}6*(1+{d('Growth of new customers')})", "#,##0"),
    ("Customers who leave", f"=-{{x}}5*{d('Customers who leave')}", None, "#,##0;-#,##0"),
    ("Customers at the end", "=SUM({x}5:{x}7)", None, "#,##0"),
    ("Revenue", f"=AVERAGE({{x}}5,{{x}}8)*{d('Price a year')}", None, "$#,##0"),
    ("Cost for customers", f"=-AVERAGE({{x}}5,{{x}}8)*{d('Cost for each customer')}", None, "$#,##0;-$#,##0"),
    ("Fixed cost", f"=-{d('Fixed cost a year')}", None, "$#,##0;-$#,##0"),
    ("Profit", "=SUM({x}9:{x}11)", None, "$#,##0;[Red]-$#,##0"),
    ("Profit of revenue", "=IF({x}9=0,0,{x}12/{x}9)", None, "0%;[Red]-0%"),
]
for name, first, later, _ in lines:
    model.append([name, *((first if y == 0 or later is None else later).format(x=col(2 + y), p=col(1 + y)) for y in range(years))])

book.sheet("Model", model, {"A": 26, f"B:{last}": 13}, tab="#3B3486")
book.title("Model", "A1", "A2")
book.header("Model", f"A4:{last}4")
book.look("Model", f"B4:{last}4", number_format="0", align="right")
for r, (_, _, _, looks) in enumerate(lines, 5):
    book.look("Model", f"B{r}:{last}{r}", number_format=looks)
book.body("Model", f"A5:{last}13")
book.total("Model", f"A8:{last}8")
book.total("Model", f"A12:{last}12")
book.chart("Model", "Result", "column", "Revenue and profit", "A16", at("Model", f"B4:{last}4"), [("Revenue", at("Model", f"B9:{last}9")), ("Profit", at("Model", f"B12:{last}12"))], width=620, number_format="$#,##0", colors=["#A9B4C2", "#3B3486"])
book.printed("Model")

book.sheet("Drivers", rows, {"A": 30, f"B:{ends}": 13})
book.title("Drivers", "A1")
book.look("Drivers", "A2:B2", bold=True)
book.inputs("Drivers", "B2")
book.add("validation", range=at("Drivers", "B2"), type="list", list=scenarios, message="The whole model follows this cell.")
book.header("Drivers", f"A4:{ends}4")
book.look("Drivers", f"B4:{ends}4", align="right")
for r, one in enumerate(drivers, 5):
    book.look("Drivers", f"B{r}:{ends}{r}", number_format=one["format"])
book.body("Drivers", f"A5:{ends}{bottom}")
book.inputs("Drivers", f"C5:{ends}{bottom}")
book.look("Drivers", f"B5:B{bottom}", bold=True)

pathlib.Path(given.output).write_text(json.dumps(book.arguments(c["title"]), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {years} years, {len(scenarios)} scenarios. To test it, set Drivers!B2 to each scenario and read Model again.")
