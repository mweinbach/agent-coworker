"""Reads a deck as a careful colleague would, and prints what to look at. It changes nothing.

The slides come from slides_read with save_to.

    python3 check_deck.py deck.data.json
"""

import argparse
import collections
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="What to look at in a deck.")
parser.add_argument("slides", help="What slides_read wrote with save_to.")
given = parser.parse_args()
slides = json.loads(pathlib.Path(given.slides).read_text(encoding="utf-8"))["slides"]

findings, titles, places = [], collections.defaultdict(list), collections.Counter()
for slide in slides:
    number = slide["position"]
    say = lambda text: findings.append(f"Slide {number}: {text}")
    title, words, pictures, boxes = "", 0, 0, 0
    for shape in slide["shapes"]:
        text = shape.get("text", "")
        kind = shape.get("placeholder")
        if kind in ("title", "ctrTitle"):
            title = text.strip()
            places[(shape["x"], shape["y"])] += kind == "title"
            continue
        if kind in ("sldNum", "ftr", "dt"):
            continue
        words += len(text.split())
        boxes += not kind
        if shape["type"] in ("chart", "picture", "table"):
            pictures += 1
        if shape["type"] in ("chart", "picture") and not shape.get("alt_text"):
            say(f"{shape['name']} has no description for people who cannot see it")
        if text.strip() and shape.get("text_size", 99) < 12:
            say(f"{shape['name']} has text of {shape['text_size']} points")
        if re.search(r"\{\{|\[insert|lorem ipsum|\bTBD\b|\bXXX", text, re.IGNORECASE):
            say(f"{shape['name']} still has a placeholder: {text[:50]}")
    if not title:
        say("has no title")
    elif len(title) > 70:
        say(f"has a title of {len(title)} letters")
    if title:
        titles[title.lower()].append(number)
    if words > 90:
        say(f"has {words} words. Move some into the notes")
    if words > 25 and not pictures and boxes < 4:
        say("has only text. Would a chart, a table, or a picture help?")
for title, numbers in titles.items():
    if len(numbers) > 1:
        findings.append(f"Slides {', '.join(map(str, numbers))} have the same title: {title}")
if len([spot for spot, count in places.items() if count]) > 1:
    findings.append(f"Titles stand in {len([1 for count in places.values() if count])} different places")

print("The story, from the titles alone:")
for slide in slides:
    title = next((shape.get("text", "") for shape in slide["shapes"] if shape.get("placeholder") in ("title", "ctrTitle")), "(none)")
    print(f"  {slide['position']}. {title}")
print("\nTo look at:" if findings else "\nNothing to look at.")
for one in findings:
    print(f"  {one}")
