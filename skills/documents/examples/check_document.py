"""Reads a document as a careful colleague would, and prints what to look at. It changes nothing.

The blocks come from doc_read with save_to.

    python3 check_document.py report.data.json
"""

import argparse
import json
import pathlib
import re

parser = argparse.ArgumentParser(description="What to look at in a document.")
parser.add_argument("blocks", help="What doc_read wrote with save_to.")
given = parser.parse_args()
blocks = json.loads(pathlib.Path(given.blocks).read_text(encoding="utf-8"))["blocks"]

findings, level, before, words = [], 0, None, 0
whole = "\n".join(block.get("text", "") for block in blocks)
for block in blocks:
    text, kind = block.get("text", "").strip(), block["type"]
    say = lambda finding: findings.append(f"{block['id']}: {finding}")
    words += len(text.split())
    if kind == "heading":
        if block["level"] > level + 1:
            say(f"jumps from level {level} to {block['level']}: {text}")
        if before and before["type"] == "heading" and before["level"] >= block["level"]:
            say(f"comes right after another heading, so that section is empty: {before['text']}")
        if text.endswith("."):
            say(f"is a heading with a period: {text}")
        level = block["level"]
    if kind == "paragraph":
        if len(text.split()) > 120:
            say(f"is a paragraph of {len(text.split())} words: {text[:60]}...")
        for sentence in re.split(r"(?<=[.!?])\s+", text):
            if len(sentence.split()) > 35:
                say(f"has a sentence of {len(sentence.split())} words: {sentence[:60]}...")
        if not text and before and not before.get("text", "x").strip():
            say("is the second empty paragraph in a row. Use space_after for distance")
    if re.search(r"\{\{|\bTBD\b|\bXXX|lorem ipsum|\[insert", text, re.IGNORECASE):
        say(f"still has a placeholder: {text[:60]}")
    before = block
# Each table and figure with a number is mentioned somewhere besides its caption.
for name in dict.fromkeys(re.findall(r"^((?:Table|Figure) \d+)\.", whole, re.MULTILINE)):
    if len(re.findall(rf"\b{name}\b", whole)) < 2:
        findings.append(f"{name} is never mentioned in the text")

print("The story, from the headings alone:")
for block in blocks:
    if block["type"] == "heading":
        print(f"  {'  ' * (block['level'] - 1)}{block['text']}")
print(f"\n{words} words, about {max(1, round(words / 230))} minutes to read.")
print("\nTo look at:" if findings else "\nNothing to look at.")
for one in findings:
    print(f"  {one}")
