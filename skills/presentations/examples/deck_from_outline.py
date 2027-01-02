"""Slides from a Markdown outline, without coordinates: each slide uses a layout of the deck.

`#` is the title, and after that a divider. `##` is a slide, `-` a point, an indented `-` a point below it, and `>` a note for
the speaker.

    python3 deck_from_outline.py outline.md --output deck_from_outline.json
"""

import argparse
import json
import pathlib

parser = argparse.ArgumentParser(description="Slides from a Markdown outline.")
parser.add_argument("outline")
parser.add_argument("--theme", default="clean", choices=["clean", "midnight", "editorial", "forest", "vivid", "slate"])
parser.add_argument("--output", required=True)
given = parser.parse_args()

slides = []
for line in pathlib.Path(given.outline).read_text(encoding="utf-8").splitlines():
    text = line.strip()
    if not text:
        continue
    if text.startswith("## "):
        slides.append({"layout": "content", "title": text[3:], "body": []})
    elif text.startswith("# "):
        slides.append({"layout": "section" if slides else "title", "title": text[2:]})
    elif not slides:
        raise SystemExit("The outline has to begin with a line such as '# Title'.")
    elif text.startswith(">"):
        last = slides[-1]
        last["notes"] = f"{last.get('notes', '')} {text[1:].strip()}".strip()
    elif text.startswith(("- ", "* ")):
        deep = line.startswith((" ", "\t"))
        slides[-1].setdefault("body", []).append({"text": text[2:], "level": 2} if deep else text[2:])
    elif slides[-1]["layout"] == "title":
        slides[-1]["subtitle"] = text
    else:
        # A line of its own is a paragraph.
        slides[-1].setdefault("body", []).append({"text": text, "bullet": False})

# More than six points do not fit well. Say so now, and not after the deck is made.
for number, slide in enumerate(slides, 1):
    if len(slide.get("body", [])) > 6:
        print(f"Slide {number} has {len(slide['body'])} points: split it. ({slide['title']})")

pathlib.Path(given.output).write_text(json.dumps({"theme": given.theme, "title": slides[0]["title"], "slides": slides}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(slides)} slides.")
