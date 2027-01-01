"""A sales dashboard: a table with all sales, key figures and charts that follow two choices, and a pivot table to explore."""

from sheet_parts import QUIET, Book, at, run


def build(c):
    """A dashboard: Dashboard with key figures and charts, Pivot for other views, and Sales, where people add rows."""
    b = Book("#5B3A8C")
    money, year = c["money"], c["year"]
    regions, products = c["regions"], c["products"]
    of_year = 'Sales[Date],">="&DATE({y},1,1),Sales[Date],"<"&DATE({y}+1,1,1)'
    chosen = 'Sales[Region],IF($E$2="All","*",$E$2)'
    this, before = of_year.format(y="$B$2"), of_year.format(y="($B$2-1)")

    rows = [[] for _ in range(8)]
    rows[0] = [c["title"]]
    rows[1] = ["Year", year, None, "Region", "All", None, "Choose in the yellow cells."]
    rows[3] = ["Revenue", None, "To the year before", None, "Orders", None, "Average order"]
    rows[4] = [f"=SUMIFS(Sales[Revenue],{this},{chosen})", None, f"=IF(SUMIFS(Sales[Revenue],{before},{chosen})=0,0,A5/SUMIFS(Sales[Revenue],{before},{chosen})-1)", None, f"=COUNTIFS({this},{chosen})", None, "=IF(E5=0,0,A5/E5)"]
    month = 7  # The header of the months. The charts stand to the right of the tables.
    rows[6] = ["Month", "=$B$2", "=$B$2-1", "Change"]
    rows = rows[:7]
    for m in range(1, 13):
        r = month + m
        rows.append([f"=DATE($B$2,{m},1)", f'=SUMIFS(Sales[Revenue],Sales[Date],">="&A{r},Sales[Date],"<"&EDATE(A{r},1),{chosen})', f'=SUMIFS(Sales[Revenue],Sales[Date],">="&EDATE(A{r},-12),Sales[Date],"<"&EDATE(A{r},-11),{chosen})', f"=B{r}-C{r}"])
    t = month + 13
    rows.append(["Total", *[f"=SUM({x}{month + 1}:{x}{month + 12})" for x in "BCD"]])
    part = t + 2
    rows += [[], ["Product", "=$B$2", "Share", "Units"]]
    for n, name in enumerate(products, part + 1):
        rows.append([name, f"=SUMIFS(Sales[Revenue],{this},{chosen},Sales[Product],$A{n})", f"=IF($A$5=0,0,B{n}/$A$5)", f"=SUMIFS(Sales[Units],{this},{chosen},Sales[Product],$A{n})"])
    place = part + len(products) + 2
    rows += [[], ["Region", "=$B$2", "Share", "Orders"]]
    for n, name in enumerate(regions, place + 1):
        rows.append([name, f"=SUMIFS(Sales[Revenue],{this},Sales[Region],$A{n})", f"=IF(SUM($B${place + 1}:$B${place + len(regions)})=0,0,B{n}/SUM($B${place + 1}:$B${place + len(regions)}))", f"=COUNTIFS({this},Sales[Region],$A{n})"])
    end = place + len(regions)

    s = b.sheet("Dashboard", rows, {"A": 18, "B:D": 12, "E:N": 11}, tab=b.color)
    b.title(s, "A1")
    b.look(s, "A2:G2", color=QUIET)
    for cell in ("B2", "E2"):
        b.inputs(s, cell)
        b.look(s, cell, align="center", bold=True)
    b.look(s, "D2", align="right")
    b.look(s, "G2", indent=1)
    b.add("validation", range=at(s, "B2"), type="list", list=[str(year - 1), str(year)], error="Choose a year from the list.")
    b.add("validation", range=at(s, "E2"), type="list", list=["All", *regions], error="Choose a region from the list.")
    b.figure(s, "A", "B", 4, money)
    b.figure(s, "C", "D", 4, "+0%;[Red]-0%;0%")
    b.figure(s, "E", "F", 4, "#,##0")
    b.figure(s, "G", "H", 4, money)
    for head, last in ((month, t), (part, place - 2), (place, end)):
        b.header(s, f"A{head}:D{head}")
        b.look(s, f"B{head}:D{head}", align="right", number_format="0")
        b.body(s, f"A{head + 1}:D{last}")
    b.look(s, f"A{month + 1}:A{month + 12}", number_format="mmm", align="left")
    b.look(s, f"B{month + 1}:D{t}", number_format=money)
    b.total(s, f"A{t}:D{t}")
    b.sign(s, f"D{month + 1}:D{t}")
    for head, last in ((part, place - 2), (place, end)):
        b.look(s, f"B{head + 1}:B{last}", number_format=money)
        b.look(s, f"C{head + 1}:C{last}", number_format="0%")
        b.look(s, f"D{head + 1}:D{last}", number_format="#,##0")
        b.add("conditional_format", range=at(s, f"C{head + 1}:C{last}"), rule={"type": "data_bar", "color": "#C9B8E4", "gradient": False, "min": {"type": "number", "value": 0}, "max": {"type": "number", "value": 1}})
    b.chart(s, "Months", "column", c["charts"]["months"], f"F{month}", at(s, f"$A${month + 1}:$A${month + 12}"), [(at(s, f"$C${month}"), at(s, f"$C${month + 1}:$C${month + 12}")), (at(s, f"$B${month}"), at(s, f"$B${month + 1}:$B${month + 12}"))], width=520, height=215, number_format=c["short_money"], colors=["#CFC6DC", b.color])
    b.part(s, "Months", "x_axis", number_format="mmm")
    b.chart(s, "Products", "bar", c["charts"]["products"], f"F{part}", at(s, f"$A${part + 1}:$A${place - 2}"), [(at(s, f"$B${part}"), at(s, f"$B${part + 1}:$B${place - 2}"))], width=255, height=185, number_format=c["short_money"], labels=True)
    b.part(s, "Products", "x_axis", reversed=True)
    b.chart(s, "Regions", "bar", c["charts"]["regions"], f"K{part}", at(s, f"$A${place + 1}:$A${end}"), [(at(s, f"$B${place}"), at(s, f"$B${place + 1}:$B${end}"))], width=230, height=185, number_format=c["short_money"], labels=True)
    b.part(s, "Regions", "x_axis", reversed=True)
    b.printed(s)

    b.sheet("Pivot", [["Explore"], ["After new rows on Sales: Data > Refresh All. Drag fields to see other views."]], {"A": 18, "B:H": 12})
    b.title("Pivot", "A1", "A2")

    d = b.sheet("Sales", [["Date", "Region", "Product", "Units", "Price", "Revenue"], *[[*row, f"=D{n}*E{n}"] for n, row in enumerate(c["sales"], 2)]], {"A": 12, "B": 14, "C": 18, "D:F": 11})
    last = len(c["sales"]) + 1
    b.add("add_table", range=at(d, f"A1:F{last}"), name="Sales", style="TableStyleLight1")
    b.header(d, "A1:F1")
    b.look(d, "D1:F1", align="right")
    b.look(d, f"A2:A{last}", number_format="yyyy-mm-dd", align="left")
    b.look(d, f"D2:D{last}", number_format="#,##0")
    b.look(d, f"E2:F{last}", number_format=money)
    for column, names in (("B", regions), ("C", products)):
        b.add("validation", range=at(d, f"{column}2:{column}{last}"), type="list", list=names, error="Choose a name from the list.")
    b.add("freeze", sheet=d, rows=1)
    b.printed(d, "portrait", "1:1")
    b.add("create_pivot", source=at(d, f"A1:F{last}"), at="Pivot!A4", name="Explore", rows=["Product"], columns=["Region"], values=[{"field": "Revenue", "number_format": money}])
    b.add("add_slicer", pivot="Explore", sheet="Pivot", field="Region", at=f"A{len(products) + 9}")
    return b.arguments(c["title"])


if __name__ == "__main__":
    run(build, __file__)
