"""The same kind of deck with the library python-pptx: a title, points with notes, a native chart, and a table.

Use it when the library is installed and you know it better. It writes the .pptx itself, so no tool has to make the file.

    python3 with_python_pptx.py regions.csv --output with_python_pptx.pptx
"""

import argparse
import csv

from pptx import Presentation
from pptx.chart.data import CategoryChartData
from pptx.dml.color import RGBColor
from pptx.enum.chart import XL_CHART_TYPE, XL_LABEL_POSITION, XL_LEGEND_POSITION
from pptx.enum.text import PP_ALIGN
from pptx.util import Inches, Pt

parser = argparse.ArgumentParser(description="A deck made with python-pptx.")
parser.add_argument("csv")
parser.add_argument("--output", required=True)
given = parser.parse_args()
with open(given.csv, newline="", encoding="utf-8-sig") as file:
    rows = list(csv.DictReader(file))
months = list(dict.fromkeys(row["month"] for row in rows))
total = lambda key, month: sum(float(row[key]) for row in rows if row["month"] == month)

INK, GREEN, GRAY = RGBColor(0x1F, 0x29, 0x37), RGBColor(0x0F, 0x76, 0x6E), RGBColor(0xA9, 0xB4, 0xC2)
deck = Presentation()
# The slides of the library are 4:3 until told otherwise, and its layouts do not follow. So each title gets its place.
deck.slide_width, deck.slide_height = Inches(13.333), Inches(7.5)


def slide(layout, title):
    page = deck.slides.add_slide(deck.slide_layouts[layout])
    head = page.shapes.title
    head.left, head.top, head.width, head.height = Inches(0.75), Inches(0.45 if layout else 2.6), Inches(11.8), Inches(1)
    head.text = title
    # Set the looks of a run, not of the frame: a new text of the frame loses them.
    head.text_frame.paragraphs[0].alignment = PP_ALIGN.LEFT
    run = head.text_frame.paragraphs[0].runs[0]
    run.font.size, run.font.bold, run.font.color.rgb = Pt(28 if layout else 40), True, INK
    return page


page = slide(0, "Sales by region")
sub = page.placeholders[1]
sub.left, sub.top, sub.width, sub.height = Inches(0.75), Inches(3.7), Inches(11.8), Inches(0.8)
sub.text = f"{months[0]} to {months[-1]}"
sub.text_frame.paragraphs[0].alignment = PP_ALIGN.LEFT

ahead = sum(total("actual", month) for month in months) >= sum(total("plan", month) for month in months)
page = slide(5, f"All regions together are {'above' if ahead else 'below'} the plan")
data = CategoryChartData()
data.categories = months
data.add_series("Plan", [total("plan", month) for month in months])
data.add_series("Actual", [total("actual", month) for month in months])
frame = page.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(0.75), Inches(1.6), Inches(11.8), Inches(5.2), data)
frame._element.nvGraphicFramePr.cNvPr.set("descr", "Plan and actual by month, all regions")  # The library has no field for it.
chart = frame.chart
chart.has_legend, chart.legend.position, chart.legend.include_in_layout = True, XL_LEGEND_POSITION.TOP, False
chart.value_axis.visible, chart.value_axis.has_major_gridlines = False, False
plot = chart.plots[0]
plot.gap_width, plot.has_data_labels = 60, True
plot.data_labels.position, plot.data_labels.font.size = XL_LABEL_POSITION.OUTSIDE_END, Pt(14)
for series, color in zip(plot.series, (GRAY, GREEN)):
    series.format.fill.solid()
    series.format.fill.fore_color.rgb = color

regions = list(dict.fromkeys(row["region"] for row in rows))
gap = lambda region: sum(float(row["actual"]) - float(row["plan"]) for row in rows if row["region"] == region)
page = slide(5, f"{max(regions, key=gap)} is furthest above its plan")
table = page.shapes.add_table(len(regions) + 1, 3, Inches(0.75), Inches(1.6), Inches(11.8), Inches(0.6 * (len(regions) + 1))).table
for column, text in enumerate(("Region", "Plan", "Actual")):
    table.cell(0, column).text = text
for number, region in enumerate(regions, 1):
    own = [row for row in rows if row["region"] == region]
    for column, text in enumerate((region, f"{sum(float(row['plan']) for row in own):,.0f}", f"{sum(float(row['actual']) for row in own):,.0f}")):
        table.cell(number, column).text = text
for line in table.rows:
    for cell in list(line.cells)[1:]:
        cell.text_frame.paragraphs[0].alignment = PP_ALIGN.RIGHT
page.notes_slide.notes_text_frame.text = f"Ask about {min(regions, key=gap)}, which is furthest below."

deck.save(given.output)
print(f"{given.output}: {len(deck.slides)} slides. Now check it with slides_read and slides_render.")
