# Porting Office to Blood

How step 7b of [blood-port.md](blood-port.md) is split. `crates/cowork-office` is 259,000 lines, so many people or agents work on it at once. Each owns whole packages, and nobody changes another's.

## Packages

Everything here is pure code (`caps: []`), except `system_fonts`. A package may depend on those above it, never on those below.

| Package | Ported from `crates/cowork-office/src/` | Wave |
| --- | --- | --- |
| `drawing` | `render/mod.rs`. Pages, steps, paths, pictures. The contract between layouts and outputs | Done |
| `office_files` | `zip_guard.rs`, the three `xml.rs` and three `package.rs` of `docs/`, `sheets/` and `slides/`, `sheets/packed.rs`, `progress.rs`, and what the `cfb` crate does (compound files, read and written) | Done |
| `code_pages` | What `encoding_rs` does, `codepage.rs` in `docs/`, `from_windows`/`to_windows` in `sheets/package.rs` | Done |
| `office_locks` | Nothing: Rust opens no file with a password. The ciphers, and the locks of all formats | Done |
| `office_html` | `html.rs`, `html/` | Done |
| `drawing_fonts` | `render/fonts.rs`, and what `skrifa` and `fontdb` do | Done |
| `system_fonts` | The font folders of each system | Done |
| `drawing_shaping` | What `harfrust`, `unicode-bidi`, `unicode-linebreak` and `unicode-segmentation` do | Done |
| `drawing_raster` | `render/raster.rs`, `image.rs`, `pattern.rs`, `symbols.rs`, `bounds.rs`, and what `tiny-skia` does | Done |
| `drawing_pdf` | `render/pdf.rs`, and what `krilla` does | Done |
| `sheet_model` | `sheets/`: `model.rs`, `numfmt.rs`, `input.rs`, `measure.rs`, and the types that `model.rs` uses from `pivot`, `slicers`, `charts`, `filter`, `protection` and `properties` | Done |
| `sheet_formulas` | `sheets/formula/` | Done |
| `vba` | `sheets/vba/`: the language itself (lexer, parser, values, statements, functions, limits), without anything of Excel or forms | Done |
| `drawing_text` | `render/text.rs`, and glyphs in `drawing_raster` and `drawing_pdf` | Done |
| `drawing_math` | Nothing: equations are new, see the docs of the package | Done |
| `drawing_charts` | One drawer for charts, from the XML of a chart part: what `chart.rs` in `slides/` and in `sheets/layout/` do, and the fills, lines and shadows of DrawingML | Done |
| `drawing_pictures` | `render/metafile.rs`, `pict.rs`, `svg.rs`, and what `resvg` does | Done |
| `vba_projects` | `vba/` (the folder beside `sheets/`), and `code`, `project`, `designer` in `sheets/vba/` | Done |
| `sheet_parts` | `sheets/`: `styles`, `charts`, `shapes`, `notes`, `protection`, `filter`, what `drawings` reads, `csv`, `text`, `describe`, `find`, and small helpers for all others (`format_number`, `split_range`, `escape_text`, `theme_xml`) | Done |
| `sheet_pivots` | `sheets/pivot/` | Done |
| `sheet_older` | `sheets/older/*.rs` (what the older formats share, with a new `.xlsx` as the result) and `older/xlsb/` | Done |
| `sheet_files` | `sheets/`: `xlsx`, `sheet_xml`, `read_cells`, `write`, `chart_data`, `slicers/`, and `vba/buttons.rs` | Done |
| `doc_files` | `docs/`: `wml`, `content`, `document`, `props`, `styles`, `numbering`, `theme`, `look`, `reading`, `shared`, `macros` | Done |
| `slide_files` | `slides/`: `deck`, `theme`, `themes`, `geometry`, `number`, `macros`, and what `text`, `table`, `paint`, `words`, `chart` and `draw` read from a file before they draw it | Done |
| `office_previews` | `xlsx.rs`, `docx.rs`, `pptx.rs`, `office_edit.rs`, `office_edit/` | Done |
| `sheet_layout` | `looks`, `html` and the folder `layout` in `sheets/` | Done |
| `sheet_xls` | `sheets/older/xls/` | Done |
| `sheet_ods` | `sheets/older/ods/` | Done |
| `sheet_drawings` | `sheets/edit/`: `chart`, `chart_font`, `chart_look`, `chart_plots`, `chart_parts`, `drawings`, `shapes`, `clip`: what they do to the parts of a file | Done |
| `sheet_edit` (with `text_file`) | The rest of the folder `edit`, and `text_file` in `sheets/` | Done |
| `markdown` | What `pulldown-cmark` does: CommonMark with tables, strikethrough and task lists, as events | Done |
| `doc_rtf` | The folder `rtf` in `docs/` | Done |
| `doc_older` | The folder `doc` in `docs/` | Done |
| `doc_edit` | The folder `edit` in `docs/`, `create` and `markdown` | Done |
| `odf` | What the readers of OpenDocument files share, from `odt` in `docs/`: values, shapes with their formulas, charts, equations | Done |
| `doc_odt` | The folder `odt` in `docs/` | Done |
| `doc_layout` | The folder `layout` in `docs/` | Done |
| `doc_session` | The folder `session` in `docs/`: a document that is open in the app, with its caret, selection and undo | Done |
| `slide_motion`, `slide_older` | `slides/motion`, `slides/ppt` | Done |
| `slide_odp` | Nothing: Rust opens no `.odp` | Done |
| `slide_layout` | `slides/`: `draw`, `chart`, `paint`, `text`, `table`, `words` and `check` | Done |
| `slide_edit` | `slides/edit` and `create` | Done |
| `slide_shows` | `slides/stage`, `letters`, `morph`, and what `motion/describe` draws: a show as finished pictures that move | Done |
| `macro_forms` | `sheets/vba/forms`: the forms that macros show. It knows nothing about Excel | Done |
| `sheet_macros` | `sheets/vba/`: `excel`, `book`, `run`, `session`, `guard`, `changes`, `r1c1`. First the workbook, sheets and ranges, then charts and shapes, pivot tables, and the other things of a sheet | Done |
| `documents` | What joins the packages of Word files, for all formats: `mod`, `read`, `plain` and `convert` in `docs/` | Done |
| `workbooks` | The same for workbooks: `mod`, `convert` and `session` in `sheets/`, with `edit_file` and `OpenFile` for changes | Done |
| `presentations` | The same for presentations: `mod` and `read` in `slides/` | Done |
| `spreadsheet_files` | `spreadsheet.rs`, `spreadsheet_staging.rs`: the files of the grid in the app, with versions and checks. It reads and writes files | Done |

## Closing the gaps

The port is done. Now Blood goes further than Rust: what is known to be wrong or missing gets done, also where Rust has the same gap. Rust stays as it is.

What was decided:

- A result that can be wrong without anybody noticing comes first, then lost content, then what is missing.
- Word's editing restrictions (`w:documentProtection`, with its exceptions) are respected by default. A caller can override them on purpose, for one document that is open or one change. An override never happens by itself, and the restrictions stay in the file unless somebody takes them off.
- Sorting in Excel leaves rows alone that a filter hides, as Excel does.

First round, side by side. Each owns its files, and nobody else changes them:

| Work | Owns |
| --- | --- |
| Moving cells: formulas, charts, names and rules follow when a part of the rows or columns moves, also from macros and tables. Sorting | `sheet_edit`: `structure`, `moving`, `rule_moves`, `rewriting`, `tables`, `sort`, `drawing_ops`. `sheet_macros`: `range_edit`, `list_things`, `tables`, `table_headers`, `totals`, `duplicates`, `book_ops` |
| Macros: the rest | The rest of `sheet_macros`, `vba`, `macro_forms` |
| Workbooks: the rest, with pivot tables and slicers | The rest of `sheet_edit`, `sheet_files`, `sheet_model`, `sheet_formulas`, `sheet_pivots`, `workbooks`, `spreadsheet_files` |
| Charts and shapes, drawn the same everywhere | A new package `drawing_charts`, `sheet_layout`, `sheet_drawings`, `sheet_parts`, the charts in `slide_layout` and `slide_files` |
| Footnotes and pages | `doc_layout` |
| Editing restrictions of Word | `doc_session`, `doc_files`, `documents` without Markdown, and `doc_edit` without what the next row owns |
| Markdown, lists, and the other Word formats | `markdown`, `doc_rtf`, `doc_odt`, `doc_older`, `documents/src/markdown.blood`, and in `doc_edit`: `markdown_blocks`, `creating`, `building`, `foreign` |
| Equations | A new package `drawing_math`, `slide_edit`, and the text in `slide_layout` and `slide_files` |
| PDF, pictures and fonts | `drawing`, `drawing_*` without the two new ones, `office_files` |
| Older workbooks | `sheet_xls`, `sheet_ods`, `sheet_older`, `code_pages` |

Second round, which joins the parts, also side by side. The owners of the first round are done, except for the older workbooks, which keep their packages:

| Work | Owns |
| --- | --- |
| Equations, charts, WordArt, tags and embedded fonts in the pages of Word documents | `doc_layout`, `drawing_math` |
| Editing Word documents: the rest of the restrictions, the caret, equations as text, Word 2003 XML and flat packages | `doc_session`, `doc_files`, `doc_edit`, `documents`, `markdown`, `doc_rtf`, `doc_odt`, `doc_older` |
| Workbooks and macros: what macros still miss in the editor, passwords for writing | `sheet_edit`, `sheet_macros`, `sheet_model`, `sheet_files`, `sheet_pivots`, `sheet_formulas`, `workbooks`, `spreadsheet_files`, `vba`, `macro_forms` |
| PDF tags, embedded fonts and turned photos, for sheets and slides | `drawing`, `drawing_*` without `drawing_math`, `sheet_layout`, `sheet_drawings`, `slide_*`, `presentations`, `office_files`, `office_previews` |

Then came a check of all files that we write with Microsoft's Open XML SDK, and a last review: about 80,000 files, most of them recorded from the tests or damaged on purpose, were read, drawn, edited, saved, and read again. Both rounds and the review are done.

### Still missing

Each package lists its limits in its `lib.blood`. These matter most to a user:

- **Word:** hyphenation, comments drawn in the margin, pages with only vertical text, and frames in cells. Controls that are bound to `customXml` change in the text only, with a note.
- **Excel:** `CUBE*`, `RTD`, `WEBSERVICE`, `STOCKHISTORY`, `IMAGE` and `FIELDVALUE` keep their saved values. `FORECAST.ETS*` is close to Excel, but not the same. Undo isn't stopped by a protected sheet.
- **PowerPoint:** SmartArt shows as a list after a change to its nodes, until PowerPoint opens the file.
- **OpenDocument presentations:** sounds of transitions, animations and clicks, and the handout page, are left out. All slides get the size of the first one, and replies to comments become comments.
- **Drawing:** charts in 3-D are flat, map charts stay as they are, and equations in Arabic go from left to right. JPEG 2000, JPEG XL, HEIC and AVIF aren't read.
- **Passwords:** files locked with a certificate or a PGP key, and Word 2 and older, don't open.

Nothing here was opened in Office itself yet, and nothing ran on Windows or Linux: there it is only built.

Two things are so on purpose:

- PDFs include the fonts that they use, also those marked as not to be embedded, as in Rust.
- If a formula names its own sheet, as `=Budget!A1` on `Budget` does, it still points to `Budget` in a copy of that sheet. Nobody has compared this with Excel.

What an app has to do:

- Call `Session.close` when the window of a document closes, and ask for `Session.page` right before drawing.
- Offer a password when `needs_password` says so. `unlock` gives a file without one, so don't write that over the original without asking.
- Let only the user decide to override restrictions, and show the notes of an edit.
- Ask `OpenFile.check_in_place` before a workbook is saved over its file.

### The skills

`skills/documents`, `spreadsheets`, `presentations` and `pdfs` tell a model how to use the tools. Both apps ship them, so `SKILL.md` has only what both can do. What only Blood has goes into `references/`, and each of those pages says that a version may lack something.

A model copies the examples, so tests run each of them: `skill_examples_tests.blood` in `office_tools`, `pdf_tools`, `memory_tools` and `workflow_tools`. They also fail when an operation of the Word, PowerPoint or PDF tools has no example. When you add one, add its example to the page in `references/`, and then run `blood/builtin_files/embed.sh`.

Each of the four skills also has finished files to start from, in `templates/`. A template has four parts: a script (`pitch.py`), its texts and numbers (`pitch.content.json`), the input of the tool that the script writes (`pitch.tool.json`), and the finished file (`pitch.pptx`). The scripts need only Python's standard library. A model writes its own content file, runs the script, and passes the result to the tool as `json_file`. `references/templates.md` explains that, and `references/design.md` has sizes, colors and recipes for what no template covers.

- After a change to a script, a content file, or what a tool draws, run `scripts/build_skill_templates.sh`, with names of templates or for all. It stops at text that does not fit and at cells with errors. It uses only the fonts that come with Cowork. Their lines are taller than those of Arial, so what fits with them fits elsewhere too. Look at the pages, then run `blood/builtin_files/embed.sh`.
- `test/skill-templates.test.ts` runs the scripts and compares what they write with the files here. `office_tools/src/skill_templates_tests.blood` makes each file from its input and runs every step and recipe of the guides.
- Each skill has a guide to scripts, `references/scripting.md`, with example scripts and made-up data in `examples/`. `scripts/run_skill_scripts.py` runs a guide from top to bottom: its Python blocks, its scripts, and its tool calls. After a change, run it with `--fixtures`, which renews the JSON files in `test/fixtures/skill-scripts`. `test/skill-scripts.test.ts` checks that the scripts still write these files, and `skill_scripts_tests.blood` in `office_tools` and `pdf_tools` runs the calls with them. Scripts called `with_*.py` need a library, and run only when `LIBRARY_PYTHON` names a Python that has it.
- All content is made up. Never put real names or numbers of a user into a template.

## Rules

The rules of [blood-port.md](blood-port.md) apply. These matter most here:

- **What we don't understand in a file survives an edit.** An element, attribute, part or record that nothing changed is written back byte for byte.
- **Rust is the reference for behavior, not for the code.** Read the Rust and its tests, and then write what Blood wants. If Rust has a bug, or a better way is clear, do it right in Blood, add a test, and list it in the package's `lib.blood` under "Different from Rust on purpose". Don't fix Rust.
- **Port all of it.** Nothing is left out quietly, stubbed, or "simplified for now". If something can't be done yet because another package isn't there, say so in the report. Unfinished work that is named is fine. Unfinished work that isn't named is the worst outcome.
- **Files come from strangers.** No input may crash, loop, or use memory without a limit. Blood traps on overflow, on an index past the end and on a cut inside a character, and a trap ends the server. So check every number from a file before you add, multiply, index or allocate with it. Limit depth, counts and sizes as Rust does. Test with cut, damaged and hostile input: cut a valid file at every length, and change bytes of it.
- **A map with keys from a file is a `std.BTreeMap`** (or `BTreeSet`), as colliding keys make a `Map` slow. A `Map` is fine for keys of our own.
- **Speed matters.** A workbook can have a million rows. Don't copy big values (`.clone()`), don't search a list inside a loop over the same list, and build output in one `std.bytes.Bytes`.
- **Errors are for the user**, in the plain words that Rust uses. A package has one error, `struct Error { message: str }` with `Show` and `Eq`, unless a caller has to tell cases apart.
- **No globals, no effects.** What Rust keeps in a `static` or reads from the system comes in as a parameter, or as a `service` with a layer.
- **Text is measured in characters where the format says so.** Office counts UTF-16 units. Blood's `str` is UTF-8 bytes.

## Contracts

- `drawing` holds what a page is made of. Read it first. A layout adds pictures to one `drawing.Pictures`, and steps name them by `PictureId`. Faces are `FaceId`s of one `FontBook`.
- `drawing_fonts` gives, for a `FaceId`: the family, `x_scale`, whether bold and italic are faked, line metrics, `glyph_of(char)`, the advance, the outline as a `drawing.Path` in font units with y up, the picture of a glyph (emoji), and the raw tables. It loads a font file through a service, `FontFiles`, so that it stays pure. The bundled Noto Sans is always there.
- Work that several threads can share goes through the service `std.tasks.Tasks`, as in `drawing_text.TextFonts.each` and `drawing_text.PdfPages`. The result is the same for any number of threads. The app provides `std.tasks.PoolTasks`, which needs `.Scheduler`; with `std.tasks.Tasks.Deterministic` it is one thread.
- `drawing_shaping` works on the raw tables of one face (`GSUB`, `GPOS`, `GDEF`, `kern`, ...) and its glyph lookup and advances, so it doesn't depend on `drawing_fonts`.
- `drawing_raster` and `drawing_pdf` take glyphs as outlines or as the bytes of a font file with the glyphs used. `drawing_text` joins them with `drawing_fonts` in wave 2.
- Glyphs can be small SVG files. Whoever draws a page, or writes it to a PDF, calls `drawing_pictures.read_svg_glyphs` with its steps first. Without that, such letters have one color.
- What a page means for a PDF is in the tags of its groups, `drawing.Tag` (`drawing/src/structure.blood`). A layout that adds them gets a PDF with a structure, and `drawing_pdf` claims PDF/UA only when it finds nothing against it.
- Whoever copies a `drawing.GroupOp` copies `blend`, `isolated` and `tags` too, best with `GroupOp { ops, ..group.clone() }`.
- `office_files` has one XML tree for all three formats, with nodes in one list and named by a number, as in the `xml.rs` for Word files. Blood can't hold a borrow into a tree while it changes it.
- `sheet_model` holds every type that describes a workbook. It doesn't read files.
- `vba` runs a macro on objects that it knows nothing about, through a trait that `sheet_macros` implements.

## Set up a worktree

A worktree has none of the files that Git ignores. Run `blood/bootstrap-worktree.sh` to copy `pkg/`, `vendor/`, `package.lock`, and the generated embedded files from the main checkout via APFS clonefile / reflink (falling back to `blood/update.sh --no-toolchain` if the main checkout isn't populated yet) without changing `~/.blood/default` for sibling worktrees:

```sh
blood/bootstrap-worktree.sh
```

Never share Rust `target/` across concurrent checkouts. Blood 0.0.30 stores its workspace cache under `~/.cache/blood` rather than a per-checkout `blood/.blood` directory (if an older `blood/.blood` remains, do not copy it with `cp -Rc` into every worktree).

## Compare with Rust

Both versions must give the same for the same file. Rust writes what it gives, and a Blood test compares.

- The Rust side is in `crates/cowork-office/src/blood_interop/<area>.rs`, one file for each area, already declared. It's inside the crate, so it can use private functions. Each test makes the expected output, and compares it with the file in the repository, or writes that file if `COWORK_WRITE_INTEROP_FIXTURE=1` is set:

  ```sh
  COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-office blood_interop::<area>
  ```

- The files are in `crates/cowork-office/tests/fixtures/interop/<area>/`. Keep an area under 1 MB. Only use content that was made for the test: no fonts, documents or pictures of others.
- The Blood side is `<package>/src/interop_tests.blood`, with the helpers of `blood/office_fixtures`. `drawing` has a small example of both sides.
- Port the Rust unit tests too. They say what matters.

## While you work

- Touch only your packages, your file in `blood_interop/`, your fixtures, and your `blood/windows_check/src/office_<package>.blood`. Call the biggest entry points of your package there, so that the Windows build compiles them.
- `workspace.blood`, `README.md`, `update.sh`, `windows_check/package.blood` and this file are changed by whoever merges. Say in your report what they need.
- If a package of someone else lacks something, write what you need in your own package and say so in the report.
- Blood takes no comments of the form `/* */`, has no `and`/`or` (`&&`, `||`), no range patterns in `match`, and no closures in variables. `$` in a string starts an expression (`$$` for the sign itself). `self`, `region` and `linear` are keywords. An element of a `for` is borrowed, so `.clone()` it to keep it. Private names share one namespace in a package, tests included. Non-linear types have `.clone()` without a `derive`. A default of a field must be a constant or a call that needs nothing. A `const` list can't be returned as a view. `std.f64` has the math functions. Look at `blood guide language`, `blood guide list`, and the `std` sources when something is unclear.
- Run one `blood` command at a time in a checkout.
- Before you finish: `blood check --all-errors`, `./check.sh lint --pkg <pkg> ...`, `./check.sh test --pkg <pkg> ...` (or `--changed`), `blood build windows_check.main --emit ir --target x86_64-pc-windows-msvc -o <temporary file>`, and the same with `x86_64-unknown-linux-gnu`. Avoid bare `blood test <pkg>/` or `<pkg>/src/lib.blood`, which pull in every reverse-dep. For Rust: your interop tests, `cargo clippy -p cowork-office --all-targets -- -D warnings`, and `cargo fmt --all --check`. `blood lint` must say "0 lint findings", as advice fails CI too. For its advice about `bool` parameters, use a struct or an enum.
