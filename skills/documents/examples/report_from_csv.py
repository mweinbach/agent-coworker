"""A short report from the answers of a survey: for each question the result in words, bars, and a table by site.

Columns of the CSV: site, question, answer.

    python3 report_from_csv.py survey.csv --title "How patients book" --output report_from_csv.json
"""

import argparse
import collections
import csv
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "templates"))
from doc_parts import bars, figures, heading, para, table

parser = argparse.ArgumentParser(description="A report from the answers of a survey.")
parser.add_argument("csv")
parser.add_argument("--title", default="Results of the survey")
parser.add_argument("--output", required=True)
given = parser.parse_args()

questions, sites = {}, []
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    for row in csv.DictReader(file):
        questions.setdefault(row["question"], []).append((row["site"], row["answer"]))
        if row["site"] not in sites:
            sites.append(row["site"])

most = max(len(rows) for rows in questions.values())
blocks = [
    para(f"This report sums up the answers from {len(sites)} sites. Each section gives the result first, and the numbers of each site below."),
    figures([{"value": str(most), "label": "people answered"}, {"value": str(len(sites)), "label": "sites"}, {"value": str(len(questions)), "label": "questions"}], "1F5F8B", "EEF4F8"),
]
for number, (question, rows) in enumerate(questions.items(), 1):
    count = collections.Counter(answer for _, answer in rows)
    ranked = [answer for answer, _ in count.most_common()]
    top, share = ranked[0], count[ranked[0]] / len(rows)
    by_site = {site: collections.Counter(answer for own, answer in rows if own == site) for site in sites}
    # Where is the top answer most and least common? That is what a reader wants to know next.
    part = lambda site: by_site[site][top] / max(1, sum(by_site[site].values()))
    high, low = max(sites, key=part), min(sites, key=part)
    blocks += [
        heading(question),
        para(f"**{share:.0%}** said “{top}”. That was most common in {high} ({part(high):.0%}) and least common in {low} ({part(low):.0%})."),
        bars([{"label": answer, "value": count[answer]} for answer in ranked], "1F5F8B", f"Figure {number}. Number of answers", steps=30),
        table([["Site", *ranked, "Total"]] + [[site, *(str(by_site[site][answer]) for answer in ranked), str(sum(by_site[site].values()))] for site in sites], [2, *[1.2] * len(ranked), 1], f"Table {number}. Answers by site", numbers=range(2, len(ranked) + 3)),
    ]
if most < 30:
    blocks.append({"type": "callout", "title": "Read with care", "text": f"Only {most} people answered. One more answer changes a share by {1 / most:.0%}."})

made = {"look": "modern", "title": given.title, "footer": {"left": given.title, "right": "Page {PAGE} of {NUMPAGES}"}, "blocks": blocks}
pathlib.Path(given.output).write_text(json.dumps(made, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{given.output}: {len(questions)} questions, {sum(map(len, questions.values()))} answers.")
