"""Results of a quarter or year for a board or leadership team: 7 slides."""

from slide_parts import BODY, BOTTOM, LEFT, TOP, WIDTH, Deck, para, points, run


def build(c):
    """Results of a period: summary, trend, what drove it, plan and actual, risks, decisions."""
    deck = Deck(
        theme="clean",
        colors={"text2": "#12343B", "accent1": "#0F766E", "accent2": "#C2571A", "accent6": "#64748B", "background2": "#F0F5F4"},
        footer=c["footer"],
        title=c["title"],
    )
    deck.slide("title", c["title"], c.get("title_notes"), subtitle=c["subtitle"])

    s = c["summary"]
    page = deck.slide("title_only", s["title"], s.get("notes"))
    page.numbers(s["numbers"])
    page.text(LEFT, TOP + 172, WIDTH, points(s["points"], size=20, after=18), height=190)

    t = c["trend"]
    page = deck.slide("title_only", t["title"], t.get("notes"))
    page.chart(LEFT, TOP, 560, 344, "column", t["categories"], t["series"], t["alt_text"], strong=len(t["series"]) if len(t["series"]) > 1 else len(t["categories"]), number_format=t["number_format"])
    page.reading(t["reading"])
    page.source(t["source"])

    d = c["drivers"]
    page = deck.slide("title_only", d["title"], d.get("notes"))
    page.chart(LEFT, TOP, 560, 344, "bar", d["categories"], [{"name": d["name"], "values": d["values"]}], d["alt_text"], strong=d["strong"], number_format=d["number_format"])
    page.reading(d["reading"])
    page.source(d["source"])

    p = c["plan"]
    page = deck.slide("title_only", p["title"], p.get("notes"))
    last = len(p["header"])

    def status(row, column, text):
        if column == last:
            return {"bold": True, "color": "accent2 darker 25%" if text in p["bad"] else "accent1 darker 25%"}

    page.table(LEFT, TOP + 4, WIDTH, [p["header"], *p["rows"]], p["widths"], numbers=p["number_columns"], size=BODY, row_height=44, look=status)
    page.source(p["source"])

    r = c["risks"]
    page = deck.slide("title_only", r["title"], r.get("notes"))
    for card in page.cards([{"heading": i["risk"], "body": i["effect"]} for i in r["items"]], height=150):
        page.add("format_text", shape=card, paragraphs=[1], color="accent2 darker 25%")
    page.text(LEFT, TOP + 192, WIDTH, [para(r["response_heading"], bold=True, size=20, space_after=12), *points(r["responses"], size=18, after=12)], height=BOTTOM - TOP - 192)

    n = c["decisions"]
    page = deck.slide("title_only", n["title"], n.get("notes"))
    page.table(LEFT, TOP + 4, WIDTH, [["Decision", "Owner", "By"], *n["rows"]], [6, 2.2, 1.3], size=18, row_height=68)
    return deck


if __name__ == "__main__":
    run(build, __file__)
