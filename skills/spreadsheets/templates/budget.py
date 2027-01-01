"""A yearly budget: a plan by category and month, a list of spending, and a summary that compares both."""

from sheet_parts import Book, at, col, run


def build(c):
    """A budget: Summary with key figures and charts, Plan, and Spending, where people add a row for each payment."""
    b = Book("#1F4E5F")
    money, year, plan = c["money"], c["year"], c["categories"]
    first, last = 5, 4 + len(plan)  # The rows of the categories, on Summary and on Plan.
    total = last + 1
    months = first + len(plan) + 4  # The first month in the second table of the summary.

    rows = [
        [c["title"]],
        ["Year", year, "Months so far", c["months_so_far"], "Change the yellow cells. Everything else is calculated."],
        [],
        ["Category", "Plan to date", "Spent", "Left", "Used", "Plan for the year"],
    ]
    for i, one in enumerate(plan):
        r = first + i
        rows.append([
            one["name"],
            f'=SUMIFS(Plan!$B{r}:$M{r},Plan!$B$4:$M$4,"<="&DATE($B$2,$D$2,1))',
            f'=SUMIFS(Spending[Amount],Spending[Category],$A{r},Spending[Date],">="&DATE($B$2,1,1),Spending[Date],"<"&DATE($B$2,$D$2+1,1))',
            f"=B{r}-C{r}",
            f"=IF(B{r}=0,0,C{r}/B{r})",
            f"=Plan!N{r}",
        ])
    rows.append(["Total", *[f"=SUM({x}{first}:{x}{last})" for x in "BCD"], f"=IF(B{total}=0,0,C{total}/B{total})", f"=SUM(F{first}:F{last})"])
    rows += [[], [], ["Month", "Plan", "Spent"]]
    assert len(rows) == months - 1
    for m in range(12):
        r = months + m
        rows.append([f"=DATE($B$2,{m + 1},1)", f"=INDEX(Plan!$B${total}:$M${total},{m + 1})", f'=IF({m + 1}>$D$2,"",SUMIFS(Spending[Amount],Spending[Date],">="&A{r},Spending[Date],"<"&EDATE(A{r},1)))'])
    checks = months + 13
    rows += [[], ["Check: not in the plan", "", f'=SUMIFS(Spending[Amount],Spending[Date],">="&DATE($B$2,1,1),Spending[Date],"<"&DATE($B$2,$D$2+1,1))-C{total}']]

    s = b.sheet("Summary", rows, {"A": 24, "B:F": 13, "G": 3, "H:P": 9}, tab="#1F4E5F")
    b.title(s, "A1")
    b.look(s, "A2:E2", color="#5B6472")
    b.inputs(s, "B2")
    b.inputs(s, "D2")
    b.look(s, "B2:D2", align="center")
    b.look(s, "E2", indent=1)
    b.add("validation", range=at(s, "D2"), type="whole", operator="between", value=1, value2=12, error="Give a month from 1 to 12.")
    for row, end in ((4, "F"), (months - 1, "C")):
        b.header(s, f"A{row}:{end}{row}")
        b.look(s, f"B{row}:{end}{row}", align="right")
    b.body(s, f"A{first}:F{last}")
    b.total(s, f"A{total}:F{total}")
    b.look(s, f"B{first}:D{total}", number_format=money)
    b.look(s, f"F{first}:F{total}", number_format=money)
    b.look(s, f"E{first}:E{total}", number_format="0%")
    b.sign(s, f"D{first}:D{total}")
    b.add("conditional_format", range=at(s, f"E{first}:E{last}"), rule={"type": "data_bar", "color": "#9DBBC6"})
    b.body(s, f"A{months}:C{months + 11}")
    b.look(s, f"A{months}:A{months + 11}", number_format="mmm", align="left")
    b.look(s, f"B{months}:C{checks}", number_format=money)
    b.add("rows", rows=at(s, "4:4"), height=31)
    b.add("rows", rows=at(s, f"{first}:{total}"), height=19)
    b.add("rows", rows=at(s, f"{months - 1}:{months + 11}"), height=19)
    b.look(s, f"A{checks}:C{checks}", size=9, color="#5B6472")
    b.add("conditional_format", range=at(s, f"C{checks}"), rule={"type": "formula", "formula": f"=ABS($C${checks})>0.005"}, format={"color": "#FFFFFF", "fill": "#B42318"})
    # The charts stand beside the two tables and are as high as these.
    b.chart(s, "Categories", "bar", c["charts"]["categories"], "H4", at(s, f"$A${first}:$A${last}"), [(at(s, "$D$4"), at(s, f"$D${first}:$D${last}"))], height=19 * (len(plan) + 2) + 12, number_format=money)
    b.part(s, "Categories", "x_axis", reversed=True, tick_labels="low")
    b.chart(s, "Months", "column", c["charts"]["months"], f"H{months - 1}", at(s, f"$A${months}:$A${months + 11}"), [(at(s, f"$C${months - 1}"), at(s, f"$C${months}:$C${months + 11}")), (at(s, f"$B${months - 1}"), at(s, f"$B${months}:$B${months + 11}"))], height=19 * 13, number_format=money, colors=["#7FA6B3", "#D9822B"])
    b.part(s, "Months", "series", series=2, type="line", line_width=2)
    b.part(s, "Months", "x_axis", number_format="mmm")
    b.add("freeze", sheet=s, rows=2)
    b.printed(s)

    grid = [["Plan by month"], ["Type the plan into the yellow cells. Insert new categories above the total, on this sheet and on Summary."], [], ["Category", *[f"=DATE(Summary!$B$2,{m + 1},1)" for m in range(12)], "Year"]]
    for i, one in enumerate(plan):
        own = one["plan"] if isinstance(one["plan"], list) else [one["plan"]] * 12
        grid.append([one["name"], *own, f"=SUM(B{first + i}:M{first + i})"])
    grid.append(["Total", *[f"=SUM({col(x)}{first}:{col(x)}{last})" for x in range(2, 15)]])
    p = b.sheet("Plan", grid, {"A": 24, "B:M": 9, "N": 11})
    b.title(p, "A1", "A2")
    b.header(p, "A4:N4")
    b.look(p, "B4:M4", number_format="mmm")
    b.look(p, "B4:N4", align="right")
    b.body(p, f"A{first}:N{last}")
    b.inputs(p, f"B{first}:M{last}")
    b.total(p, f"A{total}:N{total}")
    b.look(p, f"B{first}:N{total}", number_format=money)
    b.look(p, f"N{first}:N{last}", bold=True)
    b.add("freeze", sheet=p, rows=4, columns=1)
    b.printed(p, repeat="4:4")

    d = b.sheet("Spending", [["Date", "Category", "What for", "Amount"], *c["spending"]], {"A": 12, "B": 24, "C": 40, "D": 12})
    end = len(c["spending"]) + 1
    b.add("add_table", range=at(d, f"A1:D{end}"), name="Spending", style="TableStyleLight1")
    b.header(d, "A1:D1")
    b.look(d, f"A2:A{end}", number_format="yyyy-mm-dd", align="left")
    b.look(d, f"D2:D{end}", number_format=money)
    b.look(d, "D1", align="right")
    b.add("validation", range=at(d, f"B2:B{end}"), type="list", list=f"=Plan!$A${first}:$A${last}", error="Choose a category from the plan.")
    b.add("freeze", sheet=d, rows=1)
    b.printed(d, "portrait", "1:1")
    return b.arguments(c["title"])


if __name__ == "__main__":
    run(build, __file__)
