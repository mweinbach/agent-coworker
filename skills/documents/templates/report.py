"""A report or research brief of three to eight pages: answer first, then the evidence."""

from doc_parts import body, figures, heading, para, run

COLOR, FILL = "1F5F8B", "EEF4F8"


def build(c):
    """A report: summary with key figures, findings with tables and bars, what to do, and how it was done."""
    blocks = [heading("Summary"), *[para(text) for text in c["summary"]["text"]], figures(c["summary"]["figures"], COLOR, FILL)]
    blocks += body(c["summary"].get("more", []), COLOR)
    for part in c["sections"]:
        blocks += [heading(part["title"]), *body(part["body"], COLOR)]
    blocks += [heading("Sources"), *body(c["sources"], COLOR)]
    return {
        "title": c["title"],
        "subtitle": c["subtitle"],
        "author": c["author"],
        "date": c["date"],
        "look": "modern",
        "page": {"size": c.get("page", "letter")},
        "header": {"left": c["title"], "right": c["date"]},
        "footer": {"left": c["author"], "right": "Page {PAGE} of {NUMPAGES}"},
        "blocks": blocks,
    }


if __name__ == "__main__":
    run(build, __file__)
