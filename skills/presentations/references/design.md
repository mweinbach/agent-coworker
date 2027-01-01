# How a good deck looks

Read this before you design slides of your own. The [templates](templates.md) already follow it.

Contents: [Plan](#plan-the-story) · [Grid and sizes](#grid-and-sizes) · [Colors](#colors) · [Which slide for which message](#which-slide-for-which-message) · [Recipes](#recipes) · [Check](#check-before-you-hand-it-over)

## Plan the story

Write the titles first, as full sentences, and read only them. They should tell the whole story. Then choose the slide for each.

| Kind of deck | Order |
| --- | --- |
| Results | Summary, trend, what drove it, plan and actual, risks, decisions |
| Pitch | Problem, solution, how it works, market, proof, price, team, what we ask for |
| Plan | Goal, what is in and out, timeline, work and owners, risks, next steps |
| Research | Question and method, the answer, one slide for each finding, what to do, limits |
| Decision | What to decide, options with the recommendation, reasons, cost and risk, next steps |
| Teaching | What people can do afterwards, one idea on each slide with an example, exercise, summary |

- Count on one and a half to two minutes for each slide of a talk. A deck that is read without a speaker may hold more words, and needs sources.
- Put the answer first. Background, methods, and details go to the end or into the notes.
- No slide twice in the same form in a row, if the content allows another.

| Weak title | Better |
| --- | --- |
| Revenue | Revenue passed the plan for the second quarter in a row |
| Market overview | Field service alone is a market of $114M |
| Next steps | We need three decisions today |

## Grid and sizes

A 16:9 slide is 960 by 540 points.

- The title begins at 54 from the left, and its text at 61, since text boxes have a small margin. Start everything below at `x` 61 and end it at 899. Text boxes with `"margins": 0` line up with the title.
- Content stands between `y` 118 and 482. A source goes to `y` 470. Below that is the footer.
- Leave 20 points between neighbors and at least 16 inside of a box. Equal things get equal sizes. For `n` columns, the width is `(838 - 20 * (n - 1)) / n`: 409 for two, 266 for three, 194.5 for four.

| Text | Size |
| --- | --- |
| A number that fills the slide | 60 to 80, bold |
| Number in a card | 40, bold |
| Point that the audience should keep | 20 to 24 |
| Heading of a card | 18 to 20, bold |
| Body, and rows of a table | 16 to 18 |
| Labels of charts, sources | 12 to 14 |

Use four or five of these in a deck, always for the same purpose. When a text does not fit, cut words or make two slides. Leave a tenth of a box free, because other computers may use a wider font.

## Colors

Choose one set for the whole deck and name colors by their role, such as `accent1`, never by their number. Then a new theme changes everything. These sets have enough contrast for text on white and on `background2`. Pass them to `slides_create`:

| Name | For | Fields |
| --- | --- | --- |
| Teal | Results, operations, health | `"theme": "clean", "colors": {"text2": "#12343B", "accent1": "#0F766E", "accent2": "#B4501E", "accent6": "#64748B", "background2": "#F0F5F4"}` |
| Cobalt | Plans, technology, public sector | `"theme": "clean", "colors": {"text2": "#1F2A44", "accent1": "#3454D1", "accent2": "#B45309", "accent6": "#64748B", "background2": "#F2F4F8"}` |
| Pine | Sustainability, food, outdoors | `"theme": "forest", "colors": {"text2": "#1F3A2E", "accent1": "#2F6B4A", "accent2": "#A8571B", "accent6": "#6B7A70", "background2": "#EFF4F0"}` |
| Plum | People, culture, education | `"theme": "clean", "colors": {"text2": "#3B1F3F", "accent1": "#7A3E82", "accent2": "#B4501E", "accent6": "#75697A", "background2": "#F6F1F7"}` |
| Graphite | Finance, law, engineering | `"theme": "slate", "colors": {"text2": "#22262B", "accent1": "#B3261E", "accent2": "#8A5A00", "accent6": "#6B7280", "background2": "#F3F4F5"}` |
| Night | Pitches and talks on a large screen | `"theme": "midnight", "colors": {"accent1": "#5EEAD4", "accent2": "#FDBA74", "accent6": "#94A3B8"}` |

- `accent1` is for what matters most on a slide. `accent2` is for warnings or a second voice. `accent6` with `lighter 40%` is for everything that only gives context. `background2` is for boxes.
- On a colored box, set the text to `background1`. For quiet text such as sources, use `accent6 darker 25%` on a light theme and `text2` on a dark one.
- With a company's colors, put its main color into `accent1`. When that color is light, such as yellow, use it for shapes and not for text.
- Never say something with color alone. Add a word or a sign, such as `+6%` or "Behind".
- Leave out lines below titles, stripes at the edge, shadows, and pictures that only decorate.

## Which slide for which message

| You want to say | Use |
| --- | --- |
| It went up or down | Column chart for up to eight periods, line chart for more |
| This is larger than that | Bar chart, sorted, with one bar in color |
| This is the one number | `big_number`, or a number of 60 points or more beside a chart |
| These parts make the whole | Stacked bar. A doughnut for up to four parts |
| These two things are related | Scatter chart with a trendline |
| It happens in this order | Steps with arrows, or a timeline |
| Choose one of these | Table with the recommended column marked |
| Three things at the same level | Cards. Not for a list of eight |
| Look at this | `picture`, as large as possible |
| Exact values matter | Table with up to seven rows. More belongs in a workbook |

## Recipes

Each is one entry of `slides` in `slides_create`. Replace the texts and numbers, and keep the places. Every `ref` may be used once in a deck, so change its number when you use a recipe twice. Timelines, a matrix of risks, and a team are in the [templates](templates.md). If your tool refuses a field, such as `corner_radius`, which rounds the corners of a box in points, this version of the app does not have it: leave it out.

**Key numbers, then what they mean.** The summary of a report. Two to four numbers, each with its change, and up to three points.

```json
{"layout": "title_only", "title": "Support answers faster, with the same team", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 61.0, "y": 126, "width": 266.0, "height": 142, "text": [{"text": "First answer", "bullet": false, "size": 14, "color": "accent6 darker 25%"}, {"text": "3.1 h", "bullet": false, "size": 40, "bold": true, "color": "text2", "font": "heading"}, {"text": "-41% to May", "bullet": false, "size": 14, "bold": true, "color": "accent1 darker 25%"}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 12, 10], "color": "text1", "size": 16, "ref": "s1_shape1"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 347.0, "y": 126, "width": 266.0, "height": 142, "text": [{"text": "Happy customers", "bullet": false, "size": 14, "color": "accent6 darker 25%"}, {"text": "92%", "bullet": false, "size": 40, "bold": true, "color": "text2", "font": "heading"}, {"text": "+4 points to May", "bullet": false, "size": 14, "bold": true, "color": "accent1 darker 25%"}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 12, 10], "color": "text1", "size": 16, "ref": "s1_shape2"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 633.0, "y": 126, "width": 266.0, "height": 142, "text": [{"text": "Requests a week", "bullet": false, "size": 14, "color": "accent6 darker 25%"}, {"text": "1,870", "bullet": false, "size": 40, "bold": true, "color": "text2", "font": "heading"}, {"text": "+12% to May", "bullet": false, "size": 14, "bold": true, "color": "accent2 darker 25%"}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 12, 10], "color": "text1", "size": 16, "ref": "s1_shape3"}, {"op": "add_text_box", "x": 61, "y": 290, "width": 838, "text": [{"text": "Saved answers cover one request in three", "bullet": true, "size": 20, "space_after": 18}, {"text": "Weekends are still slow: 9 hours to the first answer", "bullet": true, "size": 20, "space_after": 18}], "size": 16, "margins": 0, "height": 190, "autofit": "none", "ref": "s1_text_box4"}]}
```

**A chart with its reading.** Any number over time or between groups. One color for what the title is about, gray for the rest, labels in place of an axis, and a card that says what to see.

```json
{"layout": "title_only", "title": "Email costs half as much as the next best channel", "add": [{"op": "add_chart", "type": "bar", "series": [{"name": "Cost for each new customer", "values": [410, 265, 240, 118]}], "x": 61, "y": 118, "width": 560, "height": 344, "alt_text": "Cost for each new customer: events 410 dollars, search 265, partners 240, email 118.", "categories": ["Events", "Search", "Partners", "Email"], "number_format": "\"$\"#,##0", "legend": "none", "ref": "s2_chart1"}, {"op": "format_chart", "shape": "s2_chart1", "part": "series", "series": 1, "fill": "accent6 lighter 40%"}, {"op": "format_chart", "shape": "s2_chart1", "part": "labels", "series": 1, "show": ["value"], "position": "outside_end", "font": {"size": 12, "color": "text1"}}, {"op": "format_chart", "shape": "s2_chart1", "part": "series", "series": 1, "point": 4, "fill": "accent1"}, {"op": "format_chart", "shape": "s2_chart1", "part": "group", "gap": 60}, {"op": "format_chart", "shape": "s2_chart1", "part": "x_axis", "font": {"size": 12, "color": "text1"}}, {"op": "format_chart", "shape": "s2_chart1", "part": "y_axis", "hidden": true, "gridlines": false, "max": 471.5}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 638, "y": 130, "width": 261, "height": 171.52, "text": [{"text": "What it means", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "Email reaches people who know us", "bullet": true, "size": 16, "space_after": 6}, {"text": "Partners bring larger customers", "bullet": true, "size": 16, "space_after": 6}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s2_shape2"}, {"op": "add_text_box", "x": 61, "y": 470, "width": 720, "text": "Source: marketing report, June 2027.", "size": 12, "margins": 0, "color": "accent6 darker 25%", "height": 18, "autofit": "none", "ref": "s2_text_box3"}]}
```

**Before and after.** A change that people should feel. The new state gets the color.

```json
{"layout": "title_only", "title": "One form replaces five emails", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 61.0, "y": 134, "width": 391.0, "height": 250, "text": [{"text": "Before", "bullet": false, "bold": true, "size": 24, "space_after": 14}, {"text": "Five emails until a trip is approved", "bullet": true, "size": 18, "space_after": 12}, {"text": "Six days on average", "bullet": true, "size": 18, "space_after": 12}, {"text": "Nobody sees where it stands", "bullet": true, "size": 18, "space_after": 12}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [28, 24, 24, 20], "color": "text1", "size": 16, "ref": "s3_shape1"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 508.0, "y": 134, "width": 391.0, "height": 250, "text": [{"text": "After", "bullet": false, "bold": true, "size": 24, "space_after": 14}, {"text": "One form, with the limits built in", "bullet": true, "size": 18, "space_after": 12}, {"text": "One day on average", "bullet": true, "size": 18, "space_after": 12}, {"text": "Status visible to everyone", "bullet": true, "size": 18, "space_after": 12}], "fill": "accent1", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [28, 24, 24, 20], "color": "background1", "size": 16, "ref": "s3_shape2"}, {"op": "add_shape", "geometry": "right_arrow", "x": 464, "y": 242, "width": 32, "height": 34, "fill": "accent1", "line": "none", "alt_text": "leads to", "ref": "s3_shape3"}]}
```

**Two by two.** Options by two measures, such as effort and effect. Mark the best field and say on each axis which way is more.

```json
{"layout": "title_only", "title": "Start with the two quick wins", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 61, "y": 122, "width": 414, "height": 152, "text": [{"text": "Plan well", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "New data model", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s4_shape1"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 485, "y": 122, "width": 414, "height": 152, "text": [{"text": "Do first", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "Saved answers, weekend shift", "bullet": false, "size": 16}], "fill": "accent1 lighter 80%", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s4_shape2"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 61, "y": 286, "width": 414, "height": 152, "text": [{"text": "Leave", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "Own chat app", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s4_shape3"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 485, "y": 286, "width": 414, "height": 152, "text": [{"text": "Do when quiet", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "New icons", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s4_shape4"}, {"op": "add_text_box", "x": 61, "y": 450, "width": 838, "text": "Higher means more effect, and further to the right means less effort.", "size": 14, "margins": 0, "color": "accent6 darker 25%", "height": 24, "autofit": "none", "ref": "s4_text_box5"}]}
```

**A process.** Three to five steps in order. Arrows are tied to the cards, so they follow when a card moves.

```json
{"layout": "title_only", "title": "A request is done in four steps", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 61.0, "y": 168, "width": 176.5, "height": 136.0, "text": [{"text": "1. Ask", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "The team fills in one form.", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s5_shape1"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 281.5, "y": 168, "width": 176.5, "height": 136.0, "text": [{"text": "2. Check", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "Finance looks at the limit.", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s5_shape2"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 502.0, "y": 168, "width": 176.5, "height": 136.0, "text": [{"text": "3. Book", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "The system books and pays.", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s5_shape3"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 722.5, "y": 168, "width": 176.5, "height": 136.0, "text": [{"text": "4. Report", "bullet": false, "bold": true, "size": 18, "space_after": 8}, {"text": "Costs appear in the budget.", "bullet": false, "size": 16}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [18, 16, 18, 14], "color": "text1", "size": 16, "ref": "s5_shape4"}, {"op": "add_line", "from_shape": "s5_shape1", "to_shape": "s5_shape2", "end_arrow": "triangle", "color": "accent1", "thickness": 2, "ref": "s5_line5"}, {"op": "add_line", "from_shape": "s5_shape2", "to_shape": "s5_shape3", "end_arrow": "triangle", "color": "accent1", "thickness": 2, "ref": "s5_line6"}, {"op": "add_line", "from_shape": "s5_shape3", "to_shape": "s5_shape4", "end_arrow": "triangle", "color": "accent1", "thickness": 2, "ref": "s5_line7"}]}
```

**A choice, with the recommendation marked.** Two or three options by the same measures. The title names the choice.

```json
{"layout": "title_only", "title": "We recommend option B", "add": [{"op": "add_table", "x": 61, "y": 126, "width": 838, "height": 270, "rows": [[{"text": "", "align": "left"}, {"text": "A. Repair", "align": "left"}, {"text": "B. Replace", "align": "left"}, {"text": "C. Rent", "align": "left"}], [{"text": "Cost in three years", "align": "left"}, {"text": "$210,000", "align": "left"}, {"text": "$180,000", "align": "left", "fill": "accent1 lighter 80%", "bold": true}, {"text": "$260,000", "align": "left"}], [{"text": "Ready by", "align": "left"}, {"text": "March", "align": "left"}, {"text": "May", "align": "left", "fill": "accent1 lighter 80%", "bold": true}, {"text": "February", "align": "left"}], [{"text": "Risk", "align": "left"}, {"text": "High", "align": "left"}, {"text": "Low", "align": "left", "fill": "accent1 lighter 80%", "bold": true}, {"text": "Medium", "align": "left"}], [{"text": "People needed", "align": "left"}, {"text": "4", "align": "left"}, {"text": "2", "align": "left", "fill": "accent1 lighter 80%", "bold": true}, {"text": "1", "align": "left"}]], "size": 18, "vertical_align": "middle", "column_widths": [266.6, 190.5, 190.5, 190.5], "style": "minimal", "total_row": false, "ref": "s6_table1"}, {"op": "add_text_box", "x": 61, "y": 418, "width": 838, "text": "B is the cheapest over three years, and two months later than C.", "size": 20, "margins": 0, "height": 40, "autofit": "none", "ref": "s6_text_box2"}]}
```

**A quote with its weight.** One voice, and the number that shows that it is not alone.

```json
{"layout": "title_only", "title": "Customers notice the difference", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 61, "y": 134, "width": 520, "height": 230, "text": [{"text": "“I asked on Sunday night and had my answer before breakfast.”", "bullet": false, "size": 26, "space_after": 18}, {"text": "Shop owner, customer for three years", "bullet": false, "size": 14, "color": "accent6 darker 25%"}], "fill": "background2", "corner_radius": 8, "line": "none", "vertical_align": "top", "align": "left", "margins": [30, 28, 30, 20], "color": "text1", "size": 16, "ref": "s7_shape1"}, {"op": "add_text_box", "x": 620, "y": 142, "width": 279, "text": "9 in 10", "size": 60, "margins": 0, "bold": true, "font": "heading", "color": "accent1", "height": 86, "autofit": "none", "ref": "s7_text_box2"}, {"op": "add_text_box", "x": 620, "y": 236, "width": 279, "text": "say that the answer solved their problem the first time", "size": 18, "margins": 0, "height": 110, "autofit": "none", "ref": "s7_text_box3"}, {"op": "add_text_box", "x": 61, "y": 470, "width": 720, "text": "Source: survey of 612 customers, June 2027.", "size": 12, "margins": 0, "color": "accent6 darker 25%", "height": 18, "autofit": "none", "ref": "s7_text_box4"}]}
```

## Check before you hand it over

1. The answer of the tool has no `issues`, and `slides_read` with `"check": true` finds nothing.
2. Look at all slides small with `"overview": true`. Titles stand at the same place, colors mean the same everywhere, and no slide looks like it came from another deck.
3. Look at each slide large. Text stays inside of its box, nothing overlaps, and the eye finds the main point in three seconds.
4. Read only the titles. They tell the story.
5. Check each number against its source, and the numbers in titles against the charts.
6. Every picture and chart has an `alt_text`, and every chart a source.
7. No text of a template is left. Search with `slides_read` and `find`.
