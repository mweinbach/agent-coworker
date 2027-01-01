"""A decision memo of one or two pages: what is asked, why, the options, and what happens next."""

from doc_parts import body, heading, para, run, table


def build(c):
    """A memo: who it is for, the decision, background, options side by side, recommendation, next steps."""
    none = {"sides": ["top", "bottom", "left", "right"], "style": "none"}
    head = [[{"text": name, "border": none, "text_format": {"bold": True}}, {"text": c[key], "border": none}] for name, key in (("To", "to"), ("From", "from"), ("Date", "date"))]
    blocks = [
        {"type": "table", "header": False, "banded": False, "rows": head, "widths": [1, 7]},
        {"type": "callout", "title": "Decision needed", "text": c["decision"]},
        heading("Background", 2),
        *body(c["background"]),
        heading("Options", 2),
        table(c["options"]["rows"], c["options"]["widths"]),
        heading("Recommendation", 2),
        *body(c["recommendation"]),
        heading("Next steps", 2),
        table([["What", "Who", "By"], *c["next"]], [5, 2, 1.6]),
    ]
    return {"title": c["about"], "look": "minimal", "page": {"size": c.get("page", "letter"), "margin_top": 64, "margin_bottom": 60}, "header": {"right": "Memo"}, "footer": {"right": "{PAGE}"}, "blocks": blocks}


if __name__ == "__main__":
    run(build, __file__)
