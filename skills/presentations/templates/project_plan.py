"""A project plan for a kickoff or a steering group: 7 slides, with a timeline and a risk matrix."""

from slide_parts import BODY, LEFT, SMALL, TOP, WIDTH, Deck, para, points, run


def timeline(page, t, top=TOP + 6, row=40, names=176):
    """Bars over periods. `start` and `end` count periods from 0, and may have a fraction."""
    step = (WIDTH - names) / len(t["periods"])
    height = row * len(t["bars"])
    for i, period in enumerate(t["periods"]):
        x = LEFT + names + i * step
        if i % 2 == 0:
            page.add("add_shape", geometry="rectangle", x=round(x, 1), y=top, width=round(step, 1), height=height + 34, fill="background2", line="none")
        page.text(round(x, 1), top + 8, round(step, 1), period, size=SMALL, height=18, bold=True, align="center", color=page.quiet)
    for i, bar in enumerate(t["bars"]):
        y = top + 34 + i * row
        page.text(LEFT, y, names - 12, bar["name"], size=14, height=row, vertical_align="middle")
        x, width = LEFT + names + bar["start"] * step, (bar["end"] - bar["start"]) * step
        fill = "accent1" if bar.get("strong") else "accent6 lighter 60%"
        page.add("add_shape", geometry="rounded_rectangle", x=round(x, 1), y=y + 7, width=round(width, 1), height=row - 14, corner_radius=5, fill=fill, line="none", alt_text=f"{bar['name']}: {bar['when']}", text=bar["when"] if width > 90 else "", size=SMALL, margins=4)
    for mark in t["milestones"]:
        x = LEFT + names + mark["at"] * step
        page.add("add_line", x1=round(x, 1), y1=top + 30, x2=round(x, 1), y2=top + height + 40, color="accent2", thickness=1.5, dash="dash")
        page.text(round(x - 75, 1), top + height + 44, 150, mark["name"], size=SMALL, height=32, bold=True, align="center", color="accent2 darker 25%")


def matrix(page, r, left=LEFT + 30, top=TOP + 6, size=100):
    """Three by three: how likely upward, how bad to the right. Each risk is a number in its field."""
    shades = [["accent2 lighter 80%", "accent2 lighter 60%", "accent2 lighter 40%"], ["background2", "accent2 lighter 80%", "accent2 lighter 60%"], ["background2", "background2", "accent2 lighter 80%"]]
    width = size * 1.35
    for i in range(3):
        for j in range(3):
            here = [str(n) for n, item in enumerate(r["items"], 1) if (3 - item["likely"], item["bad"] - 1) == (i, j)]
            page.add("add_shape", geometry="rectangle", x=left + j * (width + 4), y=top + i * (size + 4), width=width, height=size, fill=shades[i][j], line="none", text="  ".join(here), size=24, bold=True, color="text1")
    page.text(left, top + 3 * (size + 4) + 4, 3 * width + 8, "How bad, from low to high", size=SMALL, height=18, color=page.quiet, align="center")
    side = page.text(left - 175, top + 146, 308, "How likely, from low to high", size=SMALL, height=16, color=page.quiet, align="center")
    page.add("set_position", shape=side, rotation=270)
    return left + 3 * (width + 4)


def build(c):
    """A project plan: goal, scope, timeline, work packages, risks, and the next steps."""
    deck = Deck(theme="slate", colors={"accent1": "#3B5BDB", "accent2": "#E8590C"}, footer=c["footer"], title=c["title"])
    deck.slide("title", c["title"], c.get("title_notes"), subtitle=c["subtitle"])

    g = c["goal"]
    page = deck.slide("title_only", g["title"], g.get("notes"))
    page.text(LEFT, TOP + 6, WIDTH, g["text"], size=20, height=64)
    page.numbers(g["numbers"], top=TOP + 90)
    page.text(LEFT, TOP + 250, WIDTH, points(g["points"], size=18, after=10), height=110)

    s = c["scope"]
    deck.slide("two_columns", s["title"], s.get("notes"), left={"heading": s["in"]["heading"], "body": s["in"]["items"]}, right={"heading": s["out"]["heading"], "body": s["out"]["items"]})

    t = c["timeline"]
    timeline(deck.slide("title_only", t["title"], t.get("notes")), t)

    w = c["work"]
    page = deck.slide("title_only", w["title"], w.get("notes"))
    page.table(LEFT, TOP + 6, WIDTH, [w["header"], *w["rows"]], w["widths"], numbers=w.get("number_columns", ()), size=BODY, row_height=48)

    r = c["risks"]
    page = deck.slide("title_only", r["title"], r.get("notes"))
    x = matrix(page, r) + 24
    told = []
    for i, item in enumerate(r["items"], 1):
        told += [para(f"{i}. {item['risk']}", bold=True, size=BODY, space_after=2), para(item["answer"], size=14, space_after=12)]
    page.text(round(x, 1), TOP + 6, round(LEFT + WIDTH - x, 1), told, height=340)

    n = c["next"]
    page = deck.slide("title_only", n["title"], n.get("notes"))
    page.table(LEFT, TOP + 6, WIDTH, [["What", "Who", "By"], *n["rows"]], [6, 2, 1.5], size=18, row_height=56)
    return deck


if __name__ == "__main__":
    run(build, __file__)
