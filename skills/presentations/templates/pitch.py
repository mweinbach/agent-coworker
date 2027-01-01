"""A pitch for a product, a company, or an idea that needs money or approval: 9 slides."""

from slide_parts import BODY, LEFT, TOP, WIDTH, Deck, columns, para, points, run


def build(c):
    """A pitch: problem, solution, how it works, market, proof, business model, team, and what we ask for."""
    deck = Deck(theme="midnight", colors={"accent1": "#5EEAD4", "accent2": "#FDBA74", "accent6": "#94A3B8"}, footer=c["footer"], title=c["title"], is_dark=True)
    deck.slide("title", c["title"], c.get("title_notes"), subtitle=c["subtitle"])

    p = c["problem"]
    page = deck.slide("title_only", p["title"], p.get("notes"))
    for (x, width), item in zip(columns(len(p["numbers"]), gap=40), p["numbers"]):
        page.text(x, TOP + 24, width, item["value"], size=66, height=94, bold=True, font="heading", color="accent2")
        page.text(x, TOP + 124, width, item["label"], size=18, height=90)
    page.text(LEFT, TOP + 250, WIDTH, p["point"], size=22, height=70)
    page.source(p["source"])

    s = c["solution"]
    page = deck.slide("title_only", s["title"], s.get("notes"))
    page.cards(s["items"], top=TOP + 24, height=176, size=18)
    page.text(LEFT, TOP + 232, WIDTH, s["point"], size=22, height=60)

    h = c["how"]
    page = deck.slide("title_only", h["title"], h.get("notes"))
    page.steps(h["steps"], top=TOP + 40, height=164)
    page.text(LEFT, TOP + 236, WIDTH, h["point"], size=BODY, color=page.quiet, height=40)

    m = c["market"]
    page = deck.slide("title_only", m["title"], m.get("notes"))
    page.chart(LEFT, TOP, 520, 340, "bar", m["categories"], [{"name": m["name"], "values": m["values"]}], m["alt_text"], strong=m["strong"], number_format=m["number_format"])
    page.text(620, TOP + 32, 279, m["number"], size=66, height=94, bold=True, font="heading", color="accent1")
    page.text(620, TOP + 134, 279, m["label"], size=18, height=120)
    page.source(m["source"])

    t = c["proof"]
    page = deck.slide("title_only", t["title"], t.get("notes"))
    page.chart(LEFT, TOP, 520, 340, "column", t["categories"], [{"name": t["name"], "values": t["values"]}], t["alt_text"], number_format=t["number_format"])
    page.panel(620, TOP + 24, 279, 230, [para(f"“{t['quote']}”", size=20, space_after=14), para(t["who"], size=14, color=page.quiet)], margins=[22, 22, 22, 18])
    page.source(t["source"])

    b = c["model"]
    page = deck.slide("title_only", b["title"], b.get("notes"))
    page.table(LEFT, TOP + 8, WIDTH, [b["header"], *b["rows"]], b["widths"], numbers=b["number_columns"], size=18, row_height=52)
    page.text(LEFT, TOP + 8 + 52 * (len(b["rows"]) + 1) + 26, WIDTH, points(b["points"], size=18, after=10), height=90)

    w = c["team"]
    page = deck.slide("title_only", w["title"], w.get("notes"))
    for (x, width), one in zip(columns(len(w["people"]), gap=28), w["people"]):
        letters = "".join(part[0] for part in one["name"].split()[:2])
        page.add("add_shape", geometry="oval", x=x, y=TOP + 30, width=84, height=84, text=letters, size=28, bold=True, fill="accent1", color="background1", line="none")
        page.text(x, TOP + 132, width, [para(one["name"], bold=True, size=20, space_after=4), para(one["role"], size=BODY, color="accent1", space_after=10), para(one["about"], size=BODY)], height=150)

    a = c["ask"]
    page = deck.slide("title_only", a["title"], a.get("notes"))
    page.text(LEFT, TOP + 12, 330, a["number"], size=80, height=114, bold=True, font="heading", color="accent1")
    page.text(LEFT, TOP + 130, 330, a["label"], size=18, height=110)
    page.chart(430, TOP, 469, 250, "bar", a["categories"], [{"name": a["name"], "values": a["values"]}], a["alt_text"], number_format=a["number_format"])
    page.text(LEFT, TOP + 280, WIDTH, a["point"], size=22, height=60)
    return deck


if __name__ == "__main__":
    run(build, __file__)
