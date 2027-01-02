---
name: presentations
description: Use when a PowerPoint deck is the input or the result (.pptx, .pptm, .ppsx, .potx, .ppt, .pps). Read or summarize slides and speaker notes; build a new presentation or pitch deck; change text, layouts, pictures, tables, charts, or theme; add animations, transitions, video, or sound; add, copy, reorder, or delete slides; or check a deck for overflow and overlap.
---

# Presentations

The built-in `slides_*` tools are enough for everything here, and they work on every computer. A library such as python-pptx is fine too when it is installed and a script is the better way, for example to make a slide for each row of a file. You can also use both on the same deck. When you write such a script:

- Use what is there. Check with an import before you plan around it, and do not install anything unless the user agrees. Without it, use the built-in tools.
- python-pptx cannot copy slides, and setting the text of a shape loses its formatting. Change existing decks with `slides_edit`.
- End with the built-in tools in any case: they check and draw the file as the user will see it.

If the `slides_*` tools are not in your tool list, search for them first. Some tools stay hidden until you look for them.

## Workflow

1. **Read.** Get the outline with `slides_read`, then the slides you need. Look at them with `slides_render`.
2. **Plan.** For a new deck, write down the story first: one sentence per slide. For an existing deck, find the slide and shape ids you will change.
3. **Make the change.** Use `slides_create` for a new deck and `slides_edit` for an existing one. Write to a new file with `output`. Use `in_place: true` only when the user asked to change that file, or when you made it yourself.
4. **Look.** Render every slide you made or changed. Read the `issues` in the answer too: they list text that does not fit, shapes that overlap, and text that is hard to read.
5. **Fix** what you see and render again. Then name the file and anything you could not do.

Slides count from 1. Lengths are points from the top left corner of the slide; a 16:9 slide is 960 by 540.

## Read

```text
slides_read {"file": "review.pptx"}
slides_read {"file": "review.pptx", "slides": "2-4"}
slides_read {"file": "review.pptx", "slides": "last", "formatting": true}
slides_read {"file": "review.pptx", "check": true}
slides_render {"file": "review.pptx", "slides": "1-4", "dpi": 60}
```

- The first form lists slide ids, titles, layouts, and the theme. The second lists each shape with its id, position, and text, and the slide's transition, animations, and media.
- Slide ids such as `s257` stay the same when slides move. Positions do not.
- Old files (`.ppt`, `.pps`, `.pot`) work like new ones, but `slides_edit` needs an `output` that ends in `.pptx` (`.ppsx` for a show, `.potx` for a template). When `slides_read` says that it has `macros`, `.pptm`, `.ppsm`, or `.potm` keeps them. Keep them unless the user wants a file without macros. The old file stays as it is. Tell the user what `left_out` names, and where the new file is.

## Start from a template

For a new deck, look first whether one of the finished decks in the `templates` folder of this skill fits:

| Template | For |
| --- | --- |
| `results_update` | Results of a quarter, year, or project |
| `pitch` | Asking for money or approval |
| `project_plan` | Kickoff or steering group, with a timeline and risks |
| `research_report` | Findings of a survey or analysis, with charts |

Each comes as a finished `.pptx`, the script that builds it, and a file with its texts and numbers. You write your own version of that file, run the script, and get the input of `slides_create`:

```bash
python3 "SKILL/templates/pitch.py" --content deck.content.json --output deck.json
```

`SKILL` stands for the skill directory. Then call `slides_create` with `"json_file": "deck.json"`. Without Python, or when your tool has no `json_file`, edit a copy of the finished deck. [references/templates.md](references/templates.md) has the steps, every field, a whole example from the request to the finished deck, and how to build slides of your own with the same parts.

For a deck that fits no template, read [references/design.md](references/design.md) first: the order of slides for each kind of deck, places and sizes, sets of colors, and ready slides to copy, such as key numbers, a chart with its reading, before and after, or a choice between options.

A deck of the user's company comes before any template.

## Create

```text
slides_create {"output": "plan.pptx", "theme": "clean", "footer": "2027 plan", "slides": [{"layout": "title", "title": "Win the mid-market", "subtitle": "Plan for 2027"}, {"title": "Three moves get us there", "body": ["Sell through partners", "Cut setup to one day", {"text": "From nine days now", "level": 2}, "Price by usage"], "notes": "Pause on setup time. It is the number one complaint."}, {"layout": "chart", "title": "Partners already bring the best growth", "chart": {"type": "column", "categories": ["2024", "2025", "2026"], "series": [{"name": "Partners", "values": [2, 5, 9]}, {"name": "Direct", "values": [6, 7, 7]}], "number_format": "$0\"M\""}, "body": "Partner revenue nearly doubled in 2026."}, {"layout": "closing", "title": "Decide by 15 January"}]}
```

Layouts: `title`, `section`, `content`, `two_columns` (`left`, `right`), `three_columns` (`columns`), `picture`, `big_number` (`number` or `numbers`), `quote`, `table`, `chart`, `closing`, `title_only`, and `blank`. Themes: `clean`, `midnight`, `editorial`, `forest`, `vivid`, and `slate`. Change any theme with `colors` and `fonts`.

To follow a company template, do not use `slides_create`. Copy the template with `slides_edit`, add slides with its own layouts, and delete its sample slides.

See [references/layouts.md](references/layouts.md) for an example of every layout.

## Edit

```text
slides_edit {"file": "review.pptx", "output": "review-new.pptx", "operations": [{"op": "set_text", "slide": "s256", "shape": "2", "text": "Third quarter review"}, {"op": "add_slide", "layout": "Title and Content", "title": "What comes next", "body": ["Hire two people", "Ship in May"], "ref": "next"}, {"op": "set_notes", "slide": "next", "text": "Ask for questions here."}]}
```

- All operations in one call are applied together or not at all.
- Give new slides and shapes a `ref` to use them later in the same call.
- `copy_slides` and `copy_shapes` can take from another deck: name it in `from_file`. Read that deck first for its ids.
- `set_text` keeps the font, size, and bullets of the old text. Set formatting only where it should differ.
- `fill`, `color`, and `line` take theme colors such as `accent1` or `accent1 lighter 60%`. Prefer them to fixed colors, so the slide follows the theme.

- Animations, transitions, video, and sound have their own operations. Add them when the user asks, or when they help to tell the story in steps.

Read the page you need before the first `slides_edit` call of that kind:

- [references/operations.md](references/operations.md): slides, text, shapes, pictures, animations, video and sound, and tables.
- [references/charts.md](references/charts.md): every chart type, and every part of a chart that can change, such as axes, labels, and single columns.
- [references/more-operations.md](references/more-operations.md): equations, shapes of your own, layouts of the deck, sections, comments, SmartArt, recipes such as a process or cards, and what to do when something fails.

## Long decks and scripts

For data from a file, the same change in many places, or anything that has to be worked out, read [references/scripting.md](references/scripting.md). It shows what the data looks like in both directions, and has tested scripts to start from: a chart for each group of a CSV file, slides from an outline, one slide for each row, new numbers in the charts of an old deck, an org chart, a timeline, and a check of a finished deck.

Your tools may have more fields than the examples on this page. Look at their input, and use these when they are there:

- `json_file` in `slides_edit` and `slides_create` is the path of a JSON file with the operations or slides. For long or repetitive changes, let a script write it and pass its path, in place of writing everything out.
- `find` in `slides_read` lists where a text is, also in tables, charts, and speaker notes. `save_to` puts all slides into a new JSON file for a script.
- An error about a field or value lists the right ones. Correct the call from it, and do not try another name.
- `overview: true` in `slides_render` shows up to 96 slides small, 12 on a picture, which shows whether the deck looks like one.

## Quality

- **One idea per slide.** The title says what the slide shows, as a short sentence: "Costs fell 12%", not "Costs". Someone who reads only the titles should get the story.
- **Few words.** At most five or six short points. Move detail into the notes or onto another slide. Do not shrink text to fit more in.
- **Readable size.** Body text of 16 points or more, and nothing under 12 except sources and footers.
- **Show, don't list.** Use a chart for a trend, a table for exact values, a big number for one fact, and shapes with lines for a process. A slide of bullets is the last choice.
- **Use the layout's placeholders** for titles and main text. Then the deck stays consistent and works with outline view and screen readers. Use text boxes only for labels and callouts.
- **Line things up.** Keep the same margins as the layout (about 54 points at the sides). Give neighbors equal sizes and equal gaps.
- **Few colors.** One accent color for what matters, gray for the rest. Do not rely on color alone.
- **Pictures** keep their proportions. Use `cover` to fill a space and `contain` when nothing may be cut off. Give each an `alt_text`.
- **Little motion.** Use one quiet transition for the whole deck and one or two effects, such as `fade` or `wipe`. A slide must make sense without them, since a PDF or a printout shows everything at once.
- **Charts** need a clear title or slide title, few series, and labels with units. Remove a legend with one entry.
- **True to the source.** Do not invent numbers, quotes, or names. Mark placeholders clearly and tell the user about them.
- **When you edit someone's deck,** match its style. Change what was asked and leave the rest.
