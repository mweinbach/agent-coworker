"""What differs between two versions of a PDF, word by word, with the page.

Both texts come from pdf_export with the format text and "page_breaks": true.

    python3 compare_texts.py old.txt new.txt
"""

import argparse
import difflib
import pathlib

parser = argparse.ArgumentParser(description="What differs between two texts of PDFs.")
parser.add_argument("old")
parser.add_argument("new")
given = parser.parse_args()


def words(path):
    """Each word with its page. Spaces and line breaks do not count, because they move with every small change."""
    pages = pathlib.Path(path).read_text(encoding="utf-8").split("\f")
    return [(page, word) for page, text in enumerate(pages, 1) for word in text.split()]


old, new = words(given.old), words(given.new)
before, after = [word for _, word in old], [word for _, word in new]
changes = 0
# In groups, so that changes next to each other stand together.
for group in difflib.SequenceMatcher(None, before, after, autojunk=False).get_grouped_opcodes(4):
    changes += 1
    line = []
    for what, a, b, c, d in group:
        if what == "equal":
            line.append(" ".join(before[a:b]))
            continue
        line += [f"[-{' '.join(before[a:b])}-]"] if a < b else []
        line += [f"{{+{' '.join(after[c:d])}+}}"] if c < d else []
    place = group[0][3]
    print(f"Page {new[min(place, len(new) - 1)][0] if new else 1}: ... {' '.join(line)} ...")
print(f"{changes} places differ." if changes else "The texts are the same. Pictures and looks can still differ: render both.")
