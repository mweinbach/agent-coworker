# Slide layouts for slides_create

Each line is one entry of `slides`. `title`, `notes`, `background`, and `add` work on every layout.

```text
{"layout": "title", "title": "Win the mid-market", "subtitle": "Plan for 2027"}
{"layout": "section", "title": "Where we stand", "body": "The market and our numbers"}
{"layout": "content", "title": "Setup takes too long", "body": ["Nine days on average", {"text": "Two weeks for large teams", "level": 2}, "Most of it is waiting for data"]}
{"layout": "content", "title": "Why now", "body": "A plain string is a paragraph without bullets."}
{"layout": "two_columns", "title": "Build or buy", "left": {"heading": "Build", "body": ["Full control", "Six months"]}, "right": {"heading": "Buy", "body": ["Live in weeks", "License cost"]}}
{"layout": "two_columns", "title": "Growth by region", "left": {"table": [["Region", "Growth"], ["North", "18%"], ["South", "11%"]]}, "right": ["North leads for the third year", "South is recovering"]}
{"layout": "three_columns", "title": "The plan has three parts", "columns": [{"heading": "Fix", "body": ["Setup time"]}, {"heading": "Grow", "body": ["Partners"]}, {"heading": "Prove", "body": ["Weekly numbers"]}]}
{"layout": "picture", "title": "The new office", "picture": "office.png", "alt_text": "Open floor with large windows", "body": "Room for 40 people"}
{"layout": "big_number", "title": "Customers stay", "number": "94%", "body": "renewed in 2026, up from 88%"}
{"layout": "big_number", "title": "The year in numbers", "numbers": [{"number": "94%", "label": "renewed"}, {"number": "$16M", "label": "revenue"}, {"number": "1 day", "label": "setup goal"}]}
{"layout": "quote", "quote": "We were live before the kickoff call ended.", "source": "Operations lead, pilot customer"}
{"layout": "table", "title": "Budget by team", "table": {"rows": [["Team", "2026", "2027"], ["Sales", 4.2, 5.1], ["Product", 3.8, 4.4], ["Total", 8, 9.5]], "total_row": true, "style": "minimal"}}
{"layout": "chart", "title": "Partners lead growth", "chart": {"type": "bar", "categories": ["Partners", "Web", "Events"], "series": [{"name": "Growth", "values": [0.8, 0.3, 0.1]}], "number_format": "0%", "data_labels": true}, "body": "Partners grew almost three times as fast as the web."}
{"layout": "title_only", "title": "How a request moves", "add": [{"op": "add_shape", "geometry": "rounded_rectangle", "x": 54, "y": 220, "width": 200, "height": 80, "text": "Request", "ref": "a"}, {"op": "add_shape", "geometry": "rounded_rectangle", "x": 380, "y": 220, "width": 200, "height": 80, "text": "Review", "ref": "b"}, {"op": "add_line", "from_shape": "a", "to_shape": "b", "end_arrow": "triangle"}]}
{"layout": "blank", "background": {"picture": "office.png"}}
{"layout": "closing", "title": "Decide by 15 January", "body": "Questions?"}
```

- `left`, `right`, and each of `columns` take text, a list, or an object with `heading` and one of `body`, `table`, `chart`, or `picture`.
- `add` takes the `add_*` operations of `slides_edit`, without `slide`. To change what you added, such as the axis of a chart, give it a `ref` and name it as `shape` in an operation such as `format_chart`, `format_shape`, or `set_table_cells` after it. [design.md](design.md) has ready slides made this way.
- Chart types: column, bar, line, area, pie, doughnut, and scatter. If your tool lists more, [charts.md](charts.md) has an example of each. Use bar for long names, line for time, and pie only for up to five parts of a whole.
