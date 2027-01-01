"""A proposal for a customer: what they get, when, at what price, and where to sign."""

from doc_parts import body, heading, para, run, signatures, table

COLOR = "7A2E1D"


def build(c):
    """A proposal with a cover: summary, situation, approach, results, timeline, price, terms, and signatures."""
    price = c["price"]
    blocks = [heading("In short"), *body(c["short"], COLOR), heading("Your situation"), *body(c["situation"], COLOR), heading("What we will do"), *body(c["approach"], COLOR)]
    blocks += [heading("What you get"), table([["Result", "What it contains", "When"], *c["results"]], [2, 4.4, 1.5])]
    blocks += [heading("Price"), para(price["text"]), table([["Part", "Days", "Price"], *price["rows"], ["Total", *price["total"]]], [5, 1, 1.5], numbers=(2, 3), total=True), *body(price["notes"], COLOR)]
    blocks += [heading("Terms"), *body(c["terms"], COLOR), heading("Agreement"), para(c["agreement"], keep_with_next=True), signatures(c["sign"])]
    return {
        "title": c["title"],
        "subtitle": c["subtitle"],
        "author": c["author"],
        "date": c["date"],
        "look": "editorial",
        "cover": True,
        "page": {"size": c.get("page", "letter"), "margin_bottom": 60},
        "header": {"left": c["title"]},
        "footer": {"left": c["author"], "right": "Page {PAGE} of {NUMPAGES}"},
        "blocks": blocks,
    }


if __name__ == "__main__":
    run(build, __file__)
