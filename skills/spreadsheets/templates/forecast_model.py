"""A forecast for five years in three scenarios: inputs, one sheet of formulas for each scenario, and a summary that compares them."""

from sheet_parts import QUIET, Book, at, col, run

NAMES = ["Low", "Base", "High"]


def build(c):
    """A model: Summary with key figures, charts, and checks, Inputs with three scenarios, and the sheets Low, Base, and High."""
    b = Book("#26437A")
    money, plain, years = c["money"], c["plain_money"], c["years"]  # Money below zero is red only where that is bad.
    inputs = c["inputs"]
    row_of = {one["key"]: 6 + i for i, one in enumerate(inputs)}
    needed = ["customers", "new", "growth", "churn", "price", "raise", "serve", "team", "team_growth", "marketing", "office", "tax", "cash"]
    for key in needed:
        row_of[key]  # A missing input stops here, and its name is told.

    # The lines of a scenario. `{c}` is the column of the year, `{p}` the one before, and i(key) the input of this scenario.
    def i(key):
        return f"INDEX(Inputs!$C${row_of[key]}:$E${row_of[key]},$B$3)"

    lines = [
        ("Customers", None, None),
        ("At the start of the year", "#,##0", (f"={i('customers')}", "={p}11")),
        ("New", "#,##0", (f"={i('new')}", f"={{p}}8*(1+{i('growth')})")),
        ("Lost", "#,##0", (f"=-{{c}}7*{i('churn')}",) * 2),
        ("On average", "#,##0", ("=({c}7+{c}11)/2",) * 2),
        ("At the end of the year", "#,##0", ("=SUM({c}7:{c}9)",) * 2),
        ("Result", None, None),
        ("Price for a customer and year", "#,##0", (f"={i('price')}", f"={{p}}13*(1+{i('raise')})")),
        ("Revenue", money, ("={c}10*{c}13",) * 2),
        ("Cost to serve", plain, (f"=-{{c}}14*{i('serve')}",) * 2),
        ("Gross profit", money, ("={c}14+{c}15",) * 2),
        ("Team", plain, (f"=-{i('team')}", f"={{p}}17*(1+{i('team_growth')})")),
        ("Marketing", plain, (f"=-{{c}}14*{i('marketing')}",) * 2),
        ("Office and other", plain, (f"=-{i('office')}",) * 2),
        ("Operating profit", money, ("=SUM({c}16:{c}19)",) * 2),
        ("Operating margin", "0%;[Red]-0%", ("=IF({c}14=0,0,{c}20/{c}14)",) * 2),
        ("Cash", None, None),
        ("At the start of the year", money, (f"={i('cash')}", "={p}26")),
        ("Operating profit", money, ("={c}20",) * 2),
        ("Tax", plain, (f"=-MAX(0,{{c}}20)*{i('tax')}",) * 2),
        ("At the end of the year", money, ("=SUM({c}23:{c}25)",) * 2),
    ]
    start, end = 6, 5 + len(lines)
    bold = [n for n, line in enumerate(lines, start) if line[0] in ("Revenue", "Gross profit", "Operating profit") and n < 22 or line[0] == "At the end of the year"]
    heads = [n for n, line in enumerate(lines, start) if line[2] is None]
    last = col(1 + len(years))
    span = [col(2 + n) for n in range(len(years))]

    # Summary. Its first columns compare the scenarios, and the charts stand below.
    s_rows = [[c["title"]], [c["question"]], [], [], [], []]
    texts = {"revenue": f"Revenue in {years[-1]}, base", "profit": f"Operating profit in {years[-1]}, base", "low": "Lowest cash, base", "low_low": "Lowest cash, low scenario"}
    s_rows[3] = [texts["revenue"], None, texts["profit"], None, texts["low"], None, texts["low_low"]]
    s_rows[4] = [f"=Base!{last}14", None, f"=Base!{last}20", None, f"=MIN(Base!B26:{last}26)", None, f"=MIN(Low!B26:{last}26)"]
    tables = []
    for text, line in (("Revenue", 14), ("Operating profit", 20), ("Cash at the end of the year", 26)):
        tables.append(len(s_rows) + 1)
        s_rows.append([text, *[str(year) for year in years]])
        s_rows += [[name, *[f"={name}!{x}{line}" for x in span]] for name in NAMES]
        s_rows.append([])
    charts = len(s_rows) + 1
    checks = charts + 19
    s_rows += [[] for _ in range(checks - len(s_rows) - 1)]
    s_rows.append(["Checks"])
    s_rows += [[f"{name}: cash at the end is cash at the start, plus all results, less all taxes", *[None] * 5, f'=IF(ABS({name}!{last}26-{name}!B23-SUM({name}!B24:{last}25))<0.01,"OK","Check")'] for name in NAMES]

    s = b.sheet("Summary", s_rows, {"A": 26, "B:H": 13}, tab=b.color)
    b.title(s, "A1", "A2")
    for first, second in ("AB", "CD", "EF", "GH"):
        b.figure(s, first, second, 4, money)
    for r in tables:
        b.header(s, f"A{r}:{last}{r}")
        b.look(s, f"B{r}:{last}{r}", align="right")
        b.body(s, f"A{r + 1}:{last}{r + 3}")
        b.look(s, f"B{r + 1}:{last}{r + 3}", number_format=money)
        b.look(s, f"A{r + 2}:{last}{r + 2}", bold=True)
    b.add("conditional_format", range=at(s, f"B{tables[1] + 1}:{last}{tables[2] + 3}"), rule={"type": "cell", "operator": "<", "value": 0}, format={"color": "#B42318"})
    for n, (name, title, r, kind) in enumerate((("Revenue", c["charts"]["revenue"], tables[0], "line"), ("Cash", c["charts"]["cash"], tables[2], "line"))):
        b.chart(s, name, kind, title, f"{'AE'[n]}{charts}", at(s, f"$B${r}:${last}${r}"), [(at(s, f"$A${r + 1 + k}"), at(s, f"$B${r + 1 + k}:${last}${r + 1 + k}")) for k in (1, 0, 2)], width=338 if n == 0 else 330, height=250, number_format=c["short_money"], colors=[b.color, "#D9822B", "#6B8F71"])
        b.part(s, name, "x_axis", tick_labels="low")
    b.look(s, f"A{checks}", bold=True)
    b.look(s, f"A{checks + 1}:G{checks + 3}", size=9, color=QUIET)
    b.add("conditional_format", range=at(s, f"G{checks + 1}:G{checks + 3}"), rule={"type": "text", "operator": "contains", "text": "Check"}, format={"color": "#FFFFFF", "fill": "#B42318"})
    b.printed(s)

    grid = [["Inputs"], ["Change only the yellow cells. Each scenario has its own column."], [], [], ["Input", "Unit", *NAMES, "Where it comes from"]]
    grid += [[one["name"], one["unit"], *one["values"], one["source"]] for one in inputs]
    n = b.sheet("Inputs", grid, {"A": 34, "B": 16, "C:E": 12, "F": 62})
    b.title(n, "A1", "A2")
    b.header(n, "A5:F5")
    b.look(n, "C5:E5", align="right")
    b.body(n, f"A6:F{5 + len(inputs)}")
    b.inputs(n, f"C6:E{5 + len(inputs)}")
    for one in inputs:
        r = row_of[one["key"]]
        b.look(n, f"C{r}:E{r}", number_format="0.0%" if one["unit"].startswith("%") else "#,##0")
        if one["unit"].startswith("%"):
            b.add("validation", range=at(n, f"C{r}:E{r}"), type="decimal", operator="between", value=-1, value2=5, error="Give a percentage, such as 12%.")
    b.look(n, f"F6:F{5 + len(inputs)}", color=QUIET, wrap=True)
    b.look(n, f"B6:B{5 + len(inputs)}", color=QUIET)
    b.look(n, f"F5:F{5 + len(inputs)}", indent=1)
    b.add("freeze", sheet=n, rows=5)
    b.printed(n)

    for number, name in enumerate(NAMES, 1):
        rows = [[f"{name} scenario"], ["Formulas only. Change the numbers on Inputs."], ["Scenario", number], [], [c["unit"], *[str(year) for year in years]]]
        for text, _, formulas in lines:
            rows.append([text] if formulas is None else [text, *[formulas[min(k, 1)].format(c=x, p=col(1 + k)) for k, x in enumerate(span)]])
        m = b.sheet(name, rows, {"A": 32, f"B:{last}": 13})
        b.title(m, "A1", "A2")
        b.look(m, "A3:B3", color=QUIET, size=9, align="left")
        b.header(m, f"A5:{last}5")
        b.look(m, f"B5:{last}5", align="right")
        b.body(m, f"A{start}:{last}{end}")
        for k, (_, form, _) in enumerate(lines, start):
            if form:
                b.look(m, f"B{k}:{last}{k}", number_format=form)
        for k in heads:
            b.look(m, f"A{k}:{last}{k}", bold=True, color=b.color, fill="#EAF0F9")
        for k in bold:
            b.total(m, f"A{k}:{last}{k}")
        b.add("freeze", sheet=m, rows=5, columns=1)
        b.printed(m)
    return b.arguments(c["title"])


if __name__ == "__main__":
    run(build, __file__)
