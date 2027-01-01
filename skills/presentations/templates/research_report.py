"""Findings of a study, a survey, or a market analysis: 8 slides, one finding each with its evidence."""

from slide_parts import LEFT, TOP, WIDTH, Deck, para, points, run


def evidence(page, f):
    """A chart on the left and what it says on the right."""
    place = (LEFT, TOP, 550, 342)
    if f["chart"] == "scatter":
        chart = page.chart(*place, "scatter", None, f["series"], f["alt_text"], labels=False, x_title=f["x_title"], y_title=f["y_title"])
        page.part(chart, "series", series=1, marker="circle", marker_size=9, marker_fill="accent1", line="none")
        page.part(chart, "trendline", series=1, add=True, type="linear", line="accent2", line_width=2, dash="dash")
        for part in ("x_title", "y_title"):
            page.part(chart, part, font={"size": 12, "bold": False, "color": "text1"})
    else:
        page.chart(*place, f["chart"], f["categories"], f["series"], f["alt_text"], strong=f.get("strong"), number_format=f["number_format"])
    page.reading(f["reading"])
    page.source(f["source"])


def build(c):
    """A research report: question, answer in short, findings with evidence, what follows, method and limits."""
    deck = Deck(theme="editorial", footer=c["footer"], title=c["title"])
    deck.slide("title", c["title"], c.get("title_notes"), subtitle=c["subtitle"])

    q = c["question"]
    page = deck.slide("title_only", q["title"], q.get("notes"))
    page.text(LEFT, TOP + 12, 500, [para(q["text"], size=20, line_spacing=1.1, space_after=24), *points(q["parts"], size=18, after=14)], height=340)
    page.reading(q["method"], x=600)

    a = c["answer"]
    page = deck.slide("title_only", a["title"], a.get("notes"))
    height = 340 / len(a["points"])
    for i, item in enumerate(a["points"]):
        y = TOP + 6 + i * height
        page.text(LEFT, y - 2, 60, str(i + 1), size=40, height=58, bold=True, font="heading", color="accent1")
        page.text(LEFT + 70, y + 4, WIDTH - 70, [para(item["claim"], bold=True, size=20, space_after=4), para(item["proof"], size=16)], height=height - 8)

    for finding in c["findings"]:
        evidence(deck.slide("title_only", finding["title"], finding.get("notes")), finding)

    w = c["so_what"]
    page = deck.slide("title_only", w["title"], w.get("notes"))
    page.cards(w["items"], top=TOP + 14, height=186, size=18)
    page.text(LEFT, TOP + 232, WIDTH, w["first"], size=22, height=70)

    m = c["limits"]
    deck.slide("two_columns", m["title"], m.get("notes"), left={"heading": m["left"]["heading"], "body": m["left"]["items"]}, right={"heading": m["right"]["heading"], "body": m["right"]["items"]})
    return deck


if __name__ == "__main__":
    run(build, __file__)
