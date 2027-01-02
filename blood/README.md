# Cowork in Blood

This folder is the [Blood](https://github.com/anomalyco/blood) port of Cowork. It sits next to the Rust code in `crates/`, and Rust is still what we ship. The order of work is in [docs/blood-port.md](../docs/blood-port.md).

This is a rewrite, not a line-by-line copy. If you find a better way to do something while porting it, do it here and say so in the pull request. Rust never calls this code.

## Set up

You need Clang 16 or newer. Then run this from the repository root, and again whenever you start work on the port:

```sh
blood/update.sh
```

It installs the latest Blood in `~/.blood` (put `~/.blood/bin` on your `PATH`), checks out the tip of psychoscript's `dev` branch in `vendor/psychoscript`, and stages the `bsqlite`, `html`, `http`, `image`, `regex`, `schedule`, `tar`, `tls`, `verify`, `walk`, `watch`, `yaml` and `zip` packages from the same Blood release in `pkg/` (in a single archive pass, cached under `${XDG_CACHE_HOME:-$HOME/.cache}/cowork-blood/pkg-v<ver>`). It also runs `config_core/embed.sh`, `prompts/embed.sh`, `builtin_files/embed.sh`, `drawing_fonts/embed.sh` and `desktop_kit/embed.sh` in parallel, skipping unchanged outputs. Re-running `update.sh` skips the installer when `blood update --check` is already current, and skips re-downloading `pkg/` when the version matches. Pass `--no-toolchain` to keep the currently installed compiler without updating `~/.blood/default`, or `--force` to refresh everything. We don't pin any of them, and CI runs the same script. If a new release breaks the port, fix the port. To find out whether a release is the cause, run it with `BLOOD_VERSION=X.Y.Z`.

In a fresh git worktree (especially when other agents share `~/.blood`), run `blood/bootstrap-worktree.sh` instead: it copies `pkg/`, `vendor/`, `package.lock`, and the generated embedded files from the primary checkout via APFS clonefile/reflink without touching `~/.blood/default`, and falls back to `update.sh --no-toolchain` if the primary checkout is not populated yet.

On Linux, `clang` and `lld` must be the same major version. Clang 20 with lld 18 fails at link time with `Invalid attribute group entry` (pass `BLOOD_CC=clang-20` if `/usr/bin/clang` is older).

## Check and test

Run these from `blood/`:

```sh
./check.sh
```

That runs `blood check --all-errors`, plus `blood lint` and `blood test` scoped to every first-party package returned by `./packages.sh` (derived directly from `workspace.blood`), so upstream advice and test suites in `vendor/` and `pkg/` stay out of our run. Pass `check`, `lint`, or `test` plus extra flags (e.g. `./check.sh test --slowest 5`) to run one phase. Use `--pkg <name>` (repeatable) to test or lint specific packages without triggering reverse-dep fan-out, or `--changed [base]` (add `--direct` to skip transitive reverse-deps, `--dry-run` to inspect commands) for fast local checks. CI uses the same `./check.sh` helper on macOS and Linux.

`./check.sh test` groups up to four small packages (measured at ≤15 seconds each in `test_costs.txt`) per invocation after assigning shards. Larger and unmeasured packages run individually. Use `--no-batch` to isolate failures; passing extra Blood arguments also disables batching. Test invocations run sequentially because a single `blood test` over all of them needs more than 40 GB of memory and concurrent `blood test` processes contend on `~/.cache/blood/v1` (slower than sequential). `./check.sh test --shard 2/8` runs the second of eight parts. CI runs the parts side by side (eight on Linux, five on macOS), passing `--skip-tag manual` so opt-in tests that require a prebuilt sidecar binary, `COWORK_WRITE_INTEROP_FIXTURE=1`, or local host fonts are skipped explicitly instead of returning early as passes. Parts are packed by measured compile time in `test_costs.txt` (test-file line count stacked `server/` with other long compiles into a 29-minute part while another part finished in 8 minutes). Do not pass a package folder (`blood test <pkg>/`), `src/lib.blood`, or `--all-reaching` during focused runs: Blood then compiles every reverse-dep of that package (use `./check.sh test --pkg <pkg>` instead).

`.blood/` is the compiler's legacy local store; Blood 0.0.30 stores its workspace and object cache under `BLOOD_CACHE_DIR` (when set) or `${XDG_CACHE_HOME:-~/.cache}/blood`. When running `blood` under an isolated `HOME` (such as `env -i HOME=...`), forward `BLOOD_CACHE_DIR` (if set) and `XDG_CACHE_HOME` so it reuses the shared cache instead of compiling cold. `blood build` defaults to `--release` while `blood test` defaults to `--dev`; pass `--dev` to local smoke builds to reuse the test object cache, and pass `--failed` or `-x` while iterating on failing tests. `vendor/`, `pkg/`, `config_core/src/bundled.blood`, `prompts/src/bundled.blood`, `builtin_files/src/bundled.blood`, `drawing_fonts/src/noto_sans.blood`, and `desktop_kit/src/inter.blood` come from `update.sh`. Git ignores all of them. The compiler also creates `package.lock` for the PDF dependency. Run `blood pkg lock` after a change of compiler or PDF package.

## Packages

| Folder | Package | Ported from | State |
| --- | --- | --- | --- |
| `wire/` | `wire` | New. Does the job of serde and schemars | Done |
| `protocol/` | `protocol` | `crates/cowork-protocol` | Done; deprecated `task/*` stays out |
| `protocol_schema/` | `protocol_schema` | New | Done |
| `js_compile/` | `js_compile` | `crates/cowork-js-vm/src/transpile.rs`, `crates/cowork-visualization/src/compiler.rs` | Done. Replaces oxc (TS strip, enums/param props/namespaces, checks, JSX, streaming repair); reuses `protocol.genui.CompiledUiProgram` and `MAX_GENUI_SOURCE_BYTES` |
| `js_vm/` | `js_vm` | `crates/cowork-js-vm` runtime | Done (`journal`, `realm`, `code_mode`, `workflow_vm`; `caps: [.Fs, .Clock]`) |
| `visualization/` | `visualization` | `crates/cowork-visualization` (SVG sanitizer + GenUI runtime) | Done (`caps: []`; rasterization behind `SvgRasterizer`) |
| `aws_auth/` | `aws_auth` | `crates/cowork-providers/src/bedrock/auth.rs` | Done (pure SigV4 + credential state machine; `caps: []`) |
| `config_core/` | `config_core` | Pure slice of `crates/cowork-config` | Done (`caps: []`). Provider specs, models.dev catalog, JSON/time helpers, and bundled JSON snapshots |
| `config/` | `config` | `crates/cowork-config` | Done. Paths, settings, model overlays, file locks, JSON stores, models.dev disk cache, and `.agent` → `.cowork` migration |
| `prompts/` | `prompts` | `prompts/`, template code in `crates/cowork-harness/src/system_prompt.rs` | Done (`caps: []`). The system prompts that come with Cowork, filled in for a session, and the two kinds of subagent: one that reads and one that can also edit. `prompts/src/tasks.blood` replaces what the shared templates say about todos, because Blood has task tools. `harness/src/prompt.blood` adds the project's instructions, the folders, the skills and the task |
| `builtin_files/` | `builtin_files` | `skills/`, `workflows/` | Done (`caps: []`). The skills and workflows that come with Cowork, with the finished Office and PDF files of their templates as Base64. The server writes them to `bundled` in the Cowork home when it starts (`server/src/builtin_files.blood`) |
| `storage/` | `storage` | `crates/cowork-storage` | Done, except for tasks. Chats, snapshots, sections and journals in `sessions.db`, and memories in `memory.sqlite` |
| `inference/` | `inference` | `crates/cowork-inference` | Done (`caps: [.Clock, .Random]`). Messages, stream events, partial JSON, prices, session costs, turn projector, continuations, retries, and which of its own tools a server gets asked for |
| `loose/` | `loose` | New | Done (`caps: []`). Reads JSON whose shape isn't certain, for the providers' formats |
| `interop/` | `interop` | New | Helpers for the tests that compare Blood with Rust. Only tests use it |
| `chat_completions/` | `chat_completions` | `crates/cowork-providers/src/chat_completions/` | Done (`caps: [.Clock, .Random]`). OpenAI's Chat Completions format, with the differences between the nine providers that speak it. No network |
| `anthropic_messages/` | `anthropic_messages` | `crates/cowork-providers/src/anthropic_messages.rs` | Done for API keys. Anthropic's Messages format. No network |
| `model_http/` | `model_http` | `crates/cowork-providers/src/sse.rs` | Done. Sends a request over HTTP or HTTPS, through a proxy if there is one, reads the events of the answer, and keeps the connection for the next request. Uses Network.framework on macOS, Schannel on Windows and the system OpenSSL on Linux. Linux builds need the development headers for OpenSSL 1.1.1 or later |
| `agent_program/` | `agent_program` | `crates/cowork-providers/src/`: `managed_runtime.rs`, `harness_mcp_bridge.rs`, `credential_proxy.rs`, `native_permission_coordinator.rs` | Done. Starts another company's agent as a program, without our keys in its environment, and speaks JSON-RPC with it. Offers it Cowork's tools as an MCP server, and keeps the provider's key from it with a small proxy |
| `agent_releases/` | `agent_releases` | `crates/cowork-providers/src/`: `managed_runtime.rs`, `claude_sdk/installer.rs`, `antigravity_acp/installer.rs`, `codex_app_server/isolation.rs` | Done (`caps: []`). Which releases of the agent programs Cowork runs, and what it checks before it does |
| `agent_runtimes/` | `agent_runtimes` | The same files | Done. Finds the Codex, Antigravity or Claude Code that the user installed, downloads the last two if they aren't there, and keeps them away from the user's own logins. Writes the hook that makes Antigravity ask before each tool. Only Claude Code uses the user's, if there is no API key |
| `antigravity_acp/` | `antigravity_acp` | `crates/cowork-providers/src/antigravity_acp/mod.rs` | Done (`caps: [.Clock, .Random]`). What we and Antigravity's `agy` say to each other: sessions, models, tool events, permissions, attachments and errors. No network or processes |
| `claude_sdk/` | `claude_sdk` | `crates/cowork-providers/src/claude_sdk/mod.rs` | Done. What we and Claude Code say to each other: arguments, events, permissions, sessions and usage. No network or processes |
| `grok_build/` | `grok_build` | None (Blood only) | Done (`caps: [.Clock, .Random]`). What we and the Grok Build SDK (`@cursor/sdk`) say to each other: sign-in, models, turns, tool calls, resume and errors, and the small Node.js bridge that carries it. No network or processes |
| `codex_app_server/` | `codex_app_server` | `crates/cowork-providers/src/codex_app_server/`, without `isolation.rs` | Done. What we and Codex's app server say to each other: threads, turns, the sandbox, approvals, tool activity and connectors. No network or processes |
| `openai_responses/` | `openai_responses` | `crates/cowork-providers/src/openai_responses.rs` | Done (`caps: [.Clock, .Random]`). OpenAI's Responses format, and what to send when OpenAI has kept the last answer. No network |
| `bedrock_converse/` | `bedrock_converse` | `crates/cowork-providers/src/bedrock/mod.rs` | Done (`caps: [.Clock, .Random]`). Amazon Bedrock's ConverseStream format, with its binary frames. No network |
| `google_interactions/` | `google_interactions` | `crates/cowork-providers/src/`: `google_interactions.rs`, `google_reasoning.rs` | Done (`caps: [.Clock, .Random]`). Google's Interactions API, with what to ask instead when Google refuses a part of a request. No network |
| `providers/` | `providers` | `crates/cowork-providers` | Started. One step with OpenAI, Anthropic, Google, Amazon Bedrock, Together, Fireworks, Firepass, NVIDIA, MiniMax, LM Studio, OpenCode Go, OpenCode Zen or Baseten, or a whole turn with Antigravity, Claude Code or Codex. Also asks a server what it can do with our tools (`check_endpoint`), downloads the models.dev catalog (`refresh_models_dev`), and asks for the lists of models (`read_models`) |
| `sign_in/` | `sign_in` | `crates/cowork-providers` (`native_login`, statuses) | Done. How to sign in to each provider, checks for what the user typed, masks and statuses. `providers` runs the programs and saves the keys |
| `model_catalog/` | `model_catalog` | `crates/cowork-providers` (model discovery and the catalog) | Done. Reads the providers' lists of models and builds the catalog that the user sees. `providers.read_models` does the asking |
| `code_mode/` | `code_mode` | `crates/cowork-tools` (`code_mode_prompt`, search in `mcp_tools` and `catalog`) | Done. Tools as TypeScript signatures, the description of `codeMode` within a limit, the search for `tools.search` and `toolSearch`, and the definitions of the four tools. Runs nothing |
| `sandbox_core/` | `sandbox_core` | Pure parts of `crates/cowork-sandbox` | Done (`caps: []`). Policies, the macOS profile, the arguments and system call filter for Linux, and which commands need approval |
| `sandbox/` | `sandbox` | `crates/cowork-sandbox` | Done for macOS and Linux. Runs a command so that it only writes where it may. Windows has no sandbox yet, so commands need approval there |
| `runtime_core/` | `runtime_core` | Pure parts of `crates/cowork-env` | Done (`caps: []`). Signatures and lists of the managed runtime, what may come out of its archive, ZIP files, and the environment of shells and of uv |
| `runtimes/` | `runtimes` | `crates/cowork-env` | Done. Downloads, installs and checks the managed runtime (Node, Python, Git, uv), picks the shell for a command, and makes Python environments with uv. On Windows it can't install a runtime that has links |
| `runtime_fixtures/` | `runtime_fixtures` | New | Makes small signed runtimes, packs and archives for tests. Only tests use it |
| `mcp_core/` | `mcp_core` | Pure parts of `crates/cowork-mcp` | Done (`caps: []`). The config and credential files, how the layers and plugins merge, names and schemas of tools, the messages of the protocol, tasks, skills and OAuth. Also what is checked of all that servers send |
| `mcp_files/` | `mcp_files` | `crates/cowork-mcp` (registry, credentials, plugins, tasks) | Done. Reads and changes the config, credentials and overrides, finds plugins, and remembers tasks that still run |
| `mcp/` | `mcp` | `crates/cowork-mcp` | Done. Connects to MCP servers that are programs or on HTTP, keeps the connections between turns, calls their tools, and signs the user in |
| `drawing/` | `drawing` | `crates/cowork-office/src/render/mod.rs` | Done (`caps: []`). Pages as lists of drawing steps, which every Office format lays out and every output draws |
| `code_pages/` | `code_pages` | What `cowork-office` uses `encoding_rs` for | Done (`caps: []`). Text in the Windows, DOS, Mac, ISO 8859 and East Asian encodings, as WHATWG defines them. A Rust test writes its table |
| `office_html/` | `office_html` | `crates/cowork-office/src/html/` | Done (`caps: []`). Reads formatted text that other programs copy as HTML, and writes ours |
| `drawing_fonts/` | `drawing_fonts` | `crates/cowork-office/src/render/fonts.rs`, `skrifa`, `fontdb` | Done (`caps: []`). Finds a font for a family or a character, and reads its glyphs and pictures. Has Noto Sans, which `embed.sh` writes |
| `system_fonts/` | `system_fonts` | `crates/cowork-office/src/render/fonts.rs`, `fontdb` | Done (`caps: [.Fs]`). Lists the installed fonts and reads their files |
| `drawing_raster/` | `drawing_raster` | `crates/cowork-office/src/render/`: `raster.rs`, `image.rs`, `pattern.rs`, `symbols.rs`, `bounds.rs`, `tiny-skia` | Done (`caps: []`). Draws a page as pixels, and reads, recolors and writes pictures |
| `drawing_pdf/` | `drawing_pdf` | `crates/cowork-office/src/render/pdf.rs`, `krilla` | Done (`caps: []`). Writes pages as a PDF: text with only the glyphs that are used, pictures, gradients, shadows and links |
| `drawing_text/` | `drawing_text` | `crates/cowork-office/src/render/text.rs`, and glyphs in `render/raster.rs` and `pdf.rs` | Done (`caps: []`). Lays out paragraphs with line breaks, tabs, alignment and text from right to left, and draws finished pages as pixels, PNG and PDF |
| `drawing_pictures/` | `drawing_pictures` | `crates/cowork-office/src/render/metafile.rs`, `pict.rs` and `svg.rs`, and the crate `resvg` | Done (`caps: []`). Pictures made of shapes (EMF, WMF, PICT and SVG) as drawing steps or pixels, and one `decode` for any picture |
| `drawing_shaping/` | `drawing_shaping` | what the crates `harfrust`, `unicode-bidi`, `unicode-linebreak` and `unicode-segmentation` do for `render/text.rs` | Done (`caps: []`). Turns text into glyphs for all scripts, with the tables of OpenType and of Apple, and finds direction, line breaks, graphemes and words. `tools/generate_tables.py` makes its Unicode tables |
| `office_files/` | `office_files` | `crates/cowork-office/src/`: `zip_guard.rs`, `progress.rs`, the `xml.rs` and `package.rs` of `docs/`, `sheets/` and `slides/`, `sheets/packed.rs`, `cfb` | Done (`caps: []`). Containers of Office files: ZIP with limits, parts and relations, an XML tree that keeps what it doesn't know, a streaming XML reader, and compound files (OLE2) |
| `office_locks/` | `office_locks` | Nothing: Rust opens no file with a password | Done (`caps: []`). Opens locked files of Office and OpenDocument with their password: packages with AES, RC4 and the older pattern of `.doc`, `.xls` and `.ppt`, and `.odt`, `.ods` and `.odp` with Blowfish, AES and Argon2 |
| `sheet_model/` | `sheet_model` | `crates/cowork-office/src/sheets/`: `model.rs`, `numfmt.rs`, `input.rs`, `measure.rs`, and the types of tables, charts, pivot tables and slicers | Done (`caps: []`). What a workbook is made of, in cells of 24 bytes and blocks of rows that undo copies only when they change, and how numbers are shown and typed values are read |
| `sheet_formulas/` | `sheet_formulas` | `crates/cowork-office/src/sheets/formula/` | Done (`caps: []`). Reads, calculates and rewrites formulas; time and random numbers are parameters, and work limits bound every calculation |
| `sheet_parts/` | `sheet_parts` | `crates/cowork-office/src/sheets/`: `styles.rs`, `charts.rs`, `shapes.rs`, `drawings.rs`, `notes.rs`, `protection.rs`, `filter.rs`, `csv.rs`, `text.rs`, `describe.rs`, `find.rs` | Done (`caps: []`). The parts of a workbook beside its cells, CSV files, and workbooks as text |
| `sheet_pivots/` | `sheet_pivots` | `crates/cowork-office/src/sheets/pivot/` | Done (`caps: []`). Reads, changes, fills and writes pivot tables, with limits on the work of every layout |
| `sheet_files/` | `sheet_files` | `crates/cowork-office/src/sheets/`: `xlsx.rs`, `sheet_xml.rs`, `sheet_xml/`, `read_cells.rs`, `write.rs`, `properties.rs`, `chart_data.rs`, `slicers/`, `vba/buttons.rs` | Done (`caps: []`). Opens and saves `.xlsx`, changes the text of single rows in large sheets, and undoes that |
| `sheet_layout/` | `sheet_layout` | `crates/cowork-office/src/sheets/`: `looks.rs`, `html.rs`, `layout/` | Done (`caps: []`). Draws sheets, charts, shapes and slicers as pictures, pages and HTML, and keeps what edits leave alone |
| `sheet_older/` | `sheet_older` | `crates/cowork-office/src/sheets/older/*.rs` and `older/xlsb/` | Done (`caps: []`). What older workbooks share, and `.xlsb` as `.xlsx` |
| `sheet_xls/` | `sheet_xls` | `crates/cowork-office/src/sheets/older/xls/` | Done (`caps: []`). `.xls` of Excel 5 to 2003 as `.xlsx` |
| `sheet_ods/` | `sheet_ods` | `crates/cowork-office/src/sheets/older/ods/` | Done (`caps: []`). `.ods` as `.xlsx` |
| `sheet_drawings/` | `sheet_drawings` | `crates/cowork-office/src/sheets/edit/`: `chart*.rs`, `drawings.rs`, `shapes.rs`, `clip.rs`, parts of `objects.rs` | Done (`caps: []`). Changes charts, shapes and pictures in the parts of a workbook, and keeps what charts show up to date |
| `sheet_edit/` | `sheet_edit` | `crates/cowork-office/src/sheets/`: `edit/`, `text_file.rs` | Done (`caps: []`). Changes an open workbook, .csv or .tsv by operations, all or nothing, with new values, undo and redo |
| `macro_forms/` | `macro_forms` | `crates/cowork-office/src/sheets/vba/forms/` | Done (`caps: []`). The forms that macros show: their controls while a macro runs, what the app draws, and what a person does in them |
| `sheet_macros/` | `sheet_macros` | `crates/cowork-office/src/sheets/vba/`: `book`, `run`, `session`, `guard`, `changes`, `r1c1`, `excel` | Done (`caps: []`). Runs the macros of a workbook on the objects of Excel, with events, timers, keys and forms: cells, tables, filters, charts, shapes, pivot tables, pages and protection |
| `spreadsheet_files/` | `spreadsheet_files` | `crates/cowork-office/src/`: `spreadsheet.rs`, `spreadsheet_staging.rs` | Done (`caps: [.Clock, .Fs, .Stdio]`). The files behind the spreadsheet grid of the app: what it shows of a workbook, versions of files, and saving with all checks |
| `workbooks/` | `workbooks` | `crates/cowork-office/src/sheets/`: `mod.rs`, `older/mod.rs`, `convert.rs`, `session.rs` | Done (`caps: []`). Workbooks of all formats: opening, text and answers for models, pages, PDF, saving in another format, changes to a file in one go, and files that stay open while they change |
| `vba/` | `vba` | `crates/cowork-office/src/sheets/vba/`, without the objects of Excel and forms | Done (`caps: []`). Runs Visual Basic for Applications without knowing Excel; the objects of the application come in through the trait `Application`, and messages and the clock through the service `Host` |
| `vba_projects/` | `vba_projects` | `crates/cowork-office/src/`: `vba/`, `sheets/vba/project.rs`, `sheets/vba/code.rs` and `code/`, `sheets/vba/designer/` | Done (`caps: []`). The container of macros: modules, protection, signatures, changes to code, new projects, and forms. It never runs a macro |
| `office_previews/` | `office_previews` | `crates/cowork-office/src/`: `xlsx.rs`, `docx.rs`, `pptx.rs`, `office_edit.rs`, `office_edit/` | Done (`caps: []`). Previews of workbooks, documents and slides as JSON, and small edits of Word and PowerPoint text that leave all other XML as it is |
| `markdown/` | `markdown` | The crate `pulldown-cmark` | Done (`caps: []`). Reads CommonMark with tables, strikethrough and task lists as events |
| `doc_files/` | `doc_files` | `crates/cowork-office/src/docs/`: `document`, `content`, `props`, `styles`, `numbering`, `theme`, `look`, `macros`, `reading`, `shared`, `wml/` | Done (`caps: []`). Word documents: content with resolved formatting, reading that follows edits and undo, and writing new documents |
| `doc_session/` | `doc_session` | `crates/cowork-office/src/docs/session/` | Done (`caps: []`). A Word document that is open in the app: caret, selection, typing, tables, search, comments, tracked changes, undo, and pages that are laid out bit by bit |
| `documents/` | `documents` | `crates/cowork-office/src/docs/`: `mod.rs`, `convert.rs`, `plain.rs`, `read.rs` | Done (`caps: []`). Opens, reads, lays out, changes and draws .docx, .doc, .rtf and .odt, with one function for each tool |
| `doc_edit/` | `doc_edit` | `crates/cowork-office/src/docs/`: `edit/`, `create.rs`, `markdown.rs` | Done (`caps: []`). Changes Word documents by operations, all or nothing, tracked or not, copies and pastes, and makes new documents from blocks or Markdown |
| `doc_layout/` | `doc_layout` | `crates/cowork-office/src/docs/layout/` | Done (`caps: []`). Lays Word documents out as pages of drawing steps, follows edits from the first changed page on, and gives lines, carets and page numbers |
| `doc_odt/` | `doc_odt` | `crates/cowork-office/src/docs/odt/`, `odt` of `docs/plain.rs` | Done (`caps: []`). Reads OpenDocument text and makes Word documents of it, with notes about what a reader would miss, and gives its plain text |
| `odf/` | `odf` | The parts of `crates/cowork-office/src/docs/odt/` that are not about Word | Done (`caps: []`). What the readers of OpenDocument files share: files as trees, values, shapes with their formulas, charts and equations |
| `doc_older/` | `doc_older` | `crates/cowork-office/src/docs/doc/` | Done (`caps: []`). Reads .doc files of Word 6 to 2003 and makes Word documents of them, or gives their text |
| `doc_rtf/` | `doc_rtf` | `crates/cowork-office/src/docs/rtf/` | Done (`caps: []`). Reads Rich Text Format and makes the parts of Word documents, with notes about what did not come along, or the text alone |
| `slide_files/` | `slide_files` | `crates/cowork-office/src/slides/`: `deck`, `theme`, `themes`, `geometry`, `number`, `macros`, and what `text`, `table`, `paint`, `words`, `chart` and `draw` read | Done (`caps: []`). Reads presentations: slides with what they inherit, colors, text settings, outlines, tables and charts, and makes new decks |
| `slide_layout/` | `slide_layout` | `crates/cowork-office/src/slides/`: `draw.rs`, `paint.rs`, `text.rs`, `table.rs`, `chart.rs`, `words.rs`, `check.rs` | Done (`caps: []`). Draws slides as drawing steps, keeps what did not change, and finds likely mistakes |
| `slide_motion/` | `slide_motion` | `crates/cowork-office/src/slides/motion/`, and `Spots` of `letters.rs` | Done (`caps: []`). Effects, transitions, sounds and films: reads them, says what they do at any time, and writes them |
| `slide_shows/` | `slide_shows` | `crates/cowork-office/src/slides/`: `stage.rs`, `letters.rs`, `morph/`, and the places of media in `motion/describe.rs` | Done (`caps: []`). Takes slides apart for shows, says where everything is in each frame, and morphs one slide into the next |
| `slide_older/` | `slide_older` | `crates/cowork-office/src/slides/ppt/` | Done (`caps: []`). Reads presentations from before 2007, also with their password, and makes new decks of them, with remarks about what did not come along |
| `slide_odp/` | `slide_odp` | Nothing: Rust opens no `.odp` | Done (`caps: []`). Reads OpenDocument presentations (`.odp`, `.otp`, `.fodp`), also with their password, and makes new decks of them, with remarks about what did not come along |
| `slide_edit/` | `slide_edit` | `crates/cowork-office/src/slides/`: `edit/`, `create.rs` | Done (`caps: []`). Changes presentations by operations, all or nothing, with typing, clipboard and undo, and makes new ones from an outline |
| `presentations/` | `presentations` | `crates/cowork-office/src/slides/`: `mod.rs`, `read.rs` | Done (`caps: []`). Presentations of all formats: opening, also with a password, text and answers for models, changes, new ones, pictures and PDF |
| `office_fixtures/` | `office_fixtures` | New | Reads the files that Rust wrote for the tests of the Office packages. Only tests use it |
| `doc_fixtures/` | `doc_fixtures` | New | Shared helpers for building and checking Word documents in tests. Only tests use it |
| `sheet_fixtures/` | `sheet_fixtures` | New | Shared soundness and interop helpers for spreadsheet tests. Only tests use it |
| `live_turn/` | `live_turn` | New | A tool to try a provider, described below |
| `tool_core/` | `tool_core` | `crates/cowork-tools/` | Tool definitions, argument validation, the turn context, approvals, cancellation and rich results |
| `tool_catalog/` | `tool_catalog` | `crates/cowork-tools/` | Turn policies, credentials-free model capabilities, tool plans, instructions and read batches |
| `tool_files/` | `tool_files` | `crates/cowork-tools/` | Workspace access, file snapshots, atomic publication and spill files |
| `file_tools/` | `file_tools` | `crates/cowork-tools/` | Read, write, edit, glob, grep and text from documents |
| `shell_tools/` | `shell_tools` | `crates/cowork-tools/` | Bash, the prepared runtime and the project sandbox |
| `web_tools/` | `web_tools` | `crates/cowork-tools/` | Fetch, downloads and search with the configured backend |
| `pdf_tools/` | `pdf_tools` | `crates/cowork-tools/` | Ten tools for PDF text, pictures, search, changes, forms, redaction and export, and the engine of the PDF viewer. Opens locked and damaged files too |
| `office_tools/` | `office_tools` | `crates/cowork-tools/` | Built-in Word, Excel, PowerPoint, OpenDocument, previews and export |
| `office_run/` | `office_run.main` | Nothing | Runs the Office and PDF tools from a shell, in the current folder, as a model would call them. `scripts/build_skill_templates.sh` makes the finished files of the skills with it |
| `macro_tools/` | `macro_tools` | `crates/cowork-tools/` | Workbook VBA inspection, editing, forms and approved execution |
| `mcp_tools/` | `mcp_tools` | `crates/cowork-tools/` | Tool discovery, policy, consent and per-turn routing over the existing MCP client |
| `model_pictures/` | `model_pictures` | none | Pictures in a type and size every provider takes: turned upright, shrunk, GIF, BMP and TIFF as PNG |
| `program_tools/` | `program_tools` | `crates/cowork-tools/` | Code mode, waiting, tool lookup, deferred calls and VM suspension |
| `interactive_tools/` | `interactive_tools` | `crates/cowork-tools/` | Questions, todos, skills, discovery and prompts |
| `html_preview/` | `html_preview` | `crates/cowork-server/` | Draws a page out of sight with macOS's WebKit, in a process of its own |
| `html_preview_alone/` | `html_preview_alone` | New | That process without a server, for CI |
| `html_tools/` | `html_tools` | `crates/cowork-tools/` | HTML artifacts and the preview service |
| `agent_tools/` | `agent_tools` | `crates/cowork-tools/` | Session calls, subagents, threads and checked Git worktrees |
| `workflow_tools/` | `workflow_tools` | `crates/cowork-tools/` | Workflow programs, child scheduling, replay, limits and costs |
| `memory_tools/` | `memory_tools` | `crates/cowork-tools/` | Persistent memory, daily files and conversation recall |
| `tools/` | `tools` | `crates/cowork-tools/` | The dispatcher for a turn and its provider, search and code paths |
| `harness/` | `harness` | `crates/cowork-harness/` | Local Responses turns, durable claims, crash recovery, settings and journal projections |
| `mobile_pair/` | `mobile_pair` | `crates/cowork-server/src/mobile_h3/` | Single-use tickets, device trust, desktop grants and request policy |
| `mobile_tls/` | `mobile_tls` | Mobile transport and listener identity | Pinned TLS on a separate opt-in port, request framing and event streams |
| [`mobile_relay/`](mobile_relay/README.md) | `mobile_relay` | `crates/cowork-server/src/mobile_h3/opentunnel.rs` | Session-only phone relay with an explicit launch grant |
| [`mobile_relay_fixture/`](mobile_relay_fixture/README.md) | `mobile_relay_fixture` | Local integration test only | Disposable loopback issuer, bridge and phone. No server dependency on the fixture |
| `server/` | `server` | `crates/cowork-server/` | Harness, approved tool and provider programs, browser RPC, workspaces and paired-device events |
| `client/` | `client` | Shared by the native terminal and desktop clients | Sidecar, loopback transport, initialization and workspace HTTP |
| `native_shell/` | `native_shell` | `crates/cowork-desktop/` | Files dropped on a window, where a window is, the menu bar of macOS, the tray icon, HTML on the clipboard, and files and pictures on the Linux clipboard. `ui` has none of these. AppKit on macOS, Win32 on Windows, XCB and D-Bus on Linux, where both are optional |
| [`desktop_kit/`](desktop_kit/README.md) | `desktop_kit` | `crates/cowork-desktop/src/views/base/` | Shared UI kit: theme tokens, typography, Lucide icons and reusable controls used by both the desktop and the UI gallery |
| `cowork-ui-gallery/` | `cowork-ui-gallery` | New | Runnable gallery of every shared desktop element: `blood run cowork-ui-gallery` |
| `desktop/` | `desktop` | `crates/cowork-desktop/` | [Native Blood desktop preview and scene runner](desktop/README.md) |
| `cli/` | `cli` | `crates/cowork-cli` | Native interactive and one-shot CLI |
| `release/` | `release` | `crates/cowork-release` | Offline release packaging, signing and verification |
| `release_tool/` | `release_tool` | `crates/cowork-release` | The program `cowork-release` around `release` |
| `delivery/` | `delivery` | Desktop release packaging | [Stage a preview bundle and check local update and rollback](delivery/README.md) |
| `updater/` | `updater` | Desktop updater | Verify manifests, version policy and archives in isolation |
| `windows_check/` | `windows_check` | New | Umbrella entry referencing every first-party package that the programs don't cover on their own, for the Linux → Windows `--emit ir` CI check |
| `vendor/psychoscript/` | `psychoscript` | [psychoscript](https://github.com/anomalyco/psychoscript), `dev` branch | Unmodified. `update.sh` keeps it at the latest commit |

The packages for Office are listed in [docs/blood-office.md](../docs/blood-office.md), with who does what. They get a row here when they are done.

To add one, create a folder with a `package.blood`, list it in `workspace.blood` (which `./packages.sh` and CI pick up automatically), import a reachable entry point in `windows_check/` so Windows cross-compilation checks it (a program goes in the list of the CI step instead, and no package may list it in `deps`), and add a row here. Set `caps` to the least the package needs. Pure code gets `caps: []`, which stops it from touching files, the network or the clock.

## Test the database against Rust

`storage/src/interop_tests.blood` and `crates/cowork-storage/tests/integration/blood_interop.rs` each read the sessions, journals and memories the other build saved, from `crates/cowork-storage/tests/fixtures/interop`. After a schema change, write both again from `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-storage --test integration write_rust_fixture
```

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 blood test storage/src/interop_tests.blood
```

## Test the config files against Rust

`config/src/interop_tests.blood` and `crates/cowork-config/tests/integration/blood_interop.rs` make the same changes to the connections, custom models, model preferences, discovery cache and config files. Each reads and changes what the other wrote, from `crates/cowork-config/tests/fixtures/interop`, and the Rust test checks that both wrote the same. After a format change, write both again from `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-config --test integration write_rust_fixture
```

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 blood test config/src/interop_tests.blood
```

## Test the model messages, prices and costs against Rust

`crates/cowork-inference/tests/integration/blood_interop.rs` saves inputs and what Rust makes of them in `crates/cowork-inference/tests/fixtures/interop`, and a test in `crates/cowork-inference/src/pricing.rs` saves the built-in prices there. `inference/src/interop_tests.blood` goes through the same files. After you change a price or a rule in Rust, write them again and make Blood match. From `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-inference blood_
```

## Test the providers against Rust

Five Rust tests save sample requests, sample answers and what Rust makes of them in `crates/cowork-providers/tests/fixtures/interop`: `tests/integration/blood_interop.rs` for Chat Completions, `src/openai_responses/blood_interop_tests.rs` for OpenAI, `src/anthropic_messages/blood_interop_tests.rs` for Anthropic, `src/bedrock/blood_interop_tests.rs` for Bedrock, and `src/google_interactions/blood_interop_tests.rs` for Google. The `interop_tests.blood` of `chat_completions/`, `openai_responses/`, `anthropic_messages/`, `bedrock_converse/` and `google_interactions/` go through the same files, and so does `bedrock_step_tests.blood` in `providers/`. The agent programs have their own: a `blood_interop_tests.rs` each for `managed_runtime.rs`, `antigravity_acp/installer.rs` and `codex_app_server/isolation.rs`, which `agent_releases/` goes through, and `src/antigravity_acp/blood_interop_tests.rs`, `src/claude_sdk/blood_interop_tests.rs` and `src/codex_app_server/blood_interop_tests.rs` for `antigravity_acp/`, `claude_sdk/` and `codex_app_server/`. After you change a format in Rust, write them again and make Blood match. From `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-providers blood_
```

## Test the sandbox against Rust

`crates/cowork-sandbox/tests/integration/blood_interop.rs` saves what Rust thinks of a few hundred commands, environments and error messages in `crates/cowork-sandbox/tests/fixtures/interop`, and `sandbox_core/src/interop_tests.blood` goes through the same file. Where Blood is stricter on purpose, the test says so. After you change a rule in Rust, write it again and make Blood match. From `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-sandbox --test integration blood_
```

The tests in `sandbox/src/live_tests.blood` run real commands that try to get out, with made-up files in `/var/tmp`. On Linux they need `bwrap` and pass without testing anything if it's missing. Set `COWORK_TEST_NEEDS_SANDBOX=1` to make them fail then, as CI does.

## Test the managed runtime against Rust

`crates/cowork-env/tests/integration/blood_interop.rs` saves environments, shells, redacted texts, checksums and versions, and a small signed runtime as a ZIP file and as packs, in `crates/cowork-env/tests/fixtures/interop`. `runtimes/src/interop_tests.blood` makes the same and installs the same. After you change a format or a rule in Rust, write them again and make Blood match. From `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-env --test integration blood_
```

## Test the MCP client against Rust

`crates/cowork-mcp/tests/integration/blood_interop.rs` saves what Rust makes of config files, credentials, plugins, tool names, schemas and skills in `crates/cowork-mcp/tests/fixtures/interop`, and `mcp_core/src/interop_tests.blood` goes through the same file. Where Blood differs on purpose, the test says so. After you change a rule in Rust, write it again and make Blood match. From `blood/`:

```sh
COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-mcp --test integration blood_
```

The tests in `mcp/` talk to made-up servers: small shell scripts, and HTTP servers on 127.0.0.1. They need no network, and never read your own servers or logins.

## Compare the tools with Rust

Run `cargo test --locked -p cowork-tools` at the root and `./check.sh test --pkg tools` from here (avoids compiling `harness/`/`server/`/`desktop/` reverse-deps). To compare an individual family, repeat `--pkg <family>`. The generators `crates/cowork-tools/tests/blood_*.rs` check recorded inputs and answers under `tests/fixtures/interop/`. The Office and macro tests also use the files created by the Office tests. Review any change to an expected answer against both implementations before regenerating it.

The registry test compares 61 built-in entries across the roles, including the names of the thread operations. The Rust fixture also contains the two old wrappers. Plans now supply either a provider's own helpers or the helpers defined in `program_tools`. A restricted session cannot activate a name that its role excluded. The descriptions and schemas for native Office, VBA and PDF describe the engines that run here. Each package lists the differences and limits at the top of its main module.

## Try the local server

The Blood server is a development build. Use a fresh home outside the workspace. The test runner below starts the server with its own home, work directory and mock Responses endpoint. Run it from the repository root on macOS or Linux.

```sh
command -v blood >/dev/null || export PATH="$HOME/.blood/bin:$PATH"
scratch=$(mktemp -d)
(cd blood && blood build server.main --dev -o "$scratch/cowork-server" --all-errors)
COWORK_TEST_SERVER_BINARY="$scratch/cowork-server" bun run test \
  --test-name-pattern='serves /cowork/health|serves /cowork/fs|enforces WebSocket subprotocol|supports sticky loopback|streams turn/start|disables tools|discovers workspace skills|round-trips spreadsheet' \
  ./test/rust-server.extensions-and-office.integration.test.ts \
  ./test/rust-server.http-and-rpc.integration.test.ts \
  ./test/rust-server.jsonrpc-turns-and-tools.integration.test.ts
```

The eight tests cover skills, MCP settings, spreadsheet edits, backups, imports, workspace files, traversal rejection, the Origin gate, negotiation and malformed messages, HTTP session isolation, streaming an actual write with a cold restart, and tool suppression and replay. Remove the temporary binary and directory afterwards. To start a server yourself, keep standard input open. EOF shuts it down.

```sh
mkdir "$scratch/work" "$scratch/home"
COWORK_HOME_OVERRIDE="$scratch/home" "$scratch/cowork-server" --dir "$scratch/work" --host 127.0.0.1 --port 0 --json
```

The first line contains the listening URLs and a fresh browser token. Keep this line private. Use the token in `X-Cowork-Browser-Token` and a separate `x-cowork-client-id` for each HTTP client. `POST /rpc` can start, steer and stop turns, and `thread/read` with `includeTurns: true` shows how one goes. Live text, and the questions of a turn, come only on a WebSocket. To run a text turn, set `OPENAI_BASE_URL` before starting the process to a test Responses endpoint of the form `http://127.0.0.1:PORT/v1`. The server sends a fixed test value and never looks up an account.

The server keeps one socket per client, and has room for 128 connections at once. One socket can have turns in several threads. A turn goes on when the socket closes, and resuming its thread on a new one shows the rest. Answer `item/commandExecution/requestApproval` with the exact string id and `{"approved":true}` or `{"approved":false}` in the RPC result. Answer `item/tool/requestUserInput` with `{"answer":"..."}`. Approval covers just that operation. An answer that nothing waits for gets an error with the same id.

The model's file tools change files in the project folder without asking, except what is in a `.git` or `.cowork` folder. Everything outside asks. To be asked about every file, set `"requireFileChangeApproval": true` in `providerOptions` of `config/config.json` in the Cowork home. A project's own settings can't change this. Commands follow the sandbox instead.

Pass `--yolo` only in a disposable workspace where the model can write and edit without confirmation. Use `tools: "none"` on a turn to suppress all tools, including questions.

The server watches each workspace and sends `cowork/workspace/fileChanged` to every ready client when a file changes, whoever wrote it. A notice about the workspace folder whose version fingerprint starts with `rescan:` means that more changed than it tells, so read everything again. `.git`, `node_modules` and Cowork's own folders are left out. Set `COWORK_DISABLE_WORKSPACE_FILE_MONITOR=1` to turn it off.

To stop a turn, send `turn/interrupt` with the `threadId` and `turnId` you received. The response says whether this request stopped a running turn. Read `turn/completed` on any socket that follows the thread for the final status. Disconnecting doesn't stop a turn. Stopping the server does. After a restart, retry its original `turn/start` with the same `clientMessageId` and arguments to read the receipt without repeating the operation. This works even with the mock provider offline.

The authenticated HTTP explorer supports `GET /cowork/fs/list`, `/cowork/fs/read`, `/cowork/fs/preview` and `POST /cowork/fs/create-directory`. Use an encoded workspace path and a separate development home. The server refuses traversal, symbolic links and multiply linked files. Use `--allow-workspace DIR` for a second root, or `--allow-workspace-container DIR` to allow its immediate children. Only the launching process can grant access. Symbolic links never enlarge that set. For browser-managed sidecars, start with `COWORK_WEB_DESKTOP_SERVICE=1` and call the desktop workspace start, status and stop endpoints with the original token. Each sidecar has its own token. A server that the desktop started also takes orders on its standard input, one JSON line each: `{"type":"open_workspace","path":DIR}` and `{"type":"close_workspace","path":DIR}`. The answer to the first comes on standard output with the address and token of the project, or with an `error`. The folder must not share files with a project that is open.

### Process permissions

The default allows local file tools and questions. `--enable-tools` adds the full local catalog, including the sandboxed command and program hosts and the thread and agent tools. A child role can narrow those capabilities. `tools: "none"` applies to the whole turn. `--enable-mcp` separately enables the saved MCP settings, subject to workspace trust and the session policy. Commands and local MCP servers start with the user's own environment, without `COWORK_*` and every variable that may be a login going by its name, such as `GITHUB_TOKEN`. A sandbox takes away more of it. The logins in the user's home folder and in Cowork's stay hidden. A workspace can list and edit settings without turning a server on for a model.

Offline catalog and status queries work with a new home. `--allow-provider-settings` opens the private development settings store. `--enable-provider NAME` opts a specific provider into use. A connection by itself cannot activate a provider. These are startup choices. Leave them off for a fixture run. Sign in to Claude Code through its own application. Do not submit a Claude subscription token to Cowork.

The CLI and desktop supervisor set `COWORK_DESKTOP_PARENT_MANAGED=1` and hold the stdin pipe open. EOF ends that listener scope and joins the workspace workers, so a server never outlives a client that was killed. A manually started server remains available until you stop it with Ctrl+C or `kill` (SIGTERM). It then stops the running turns, saves them, ends their commands and exits with status 0.

Model memory starts off, except in the desktop app, which starts its server with `--enable-tools --enable-mcp --memory auto`. When launching a server, CLI or desktop with its own server, choose one of these settings.

| Launch option | Behavior |
| --- | --- |
| `--memory off` (default) | Omit notes from prompts, tools and automatic writes. |
| `--memory review` | Include workspace notes and require approval for model writes. Automatic extraction stays off. |
| `--memory auto` | Allow memory writes and learn from turns. With advanced memory on, a model reads what the user said after each turn and saves at most one note per batch. It is the one chosen in the settings, or a small one of the chat's provider. Antigravity is never asked. Otherwise only lines such as "Remember: ..." are saved. |

The workspace selects the storage format. The launcher controls the grant and review policy. `--enable-tools` alone cannot enable memory. The session settings report the host grant even when an individual turn disables tools.

### Select a listener and provider programs

The desktop listener starts on loopback. Only an explicit `--host 0.0.0.0` binds all IPv4 interfaces. Startup still reports loopback URLs to the local client. Use `hostHints` to choose an address. This requires a browser access token and an eligible Origin. Sticky HTTP RPC and phone administration remain local. A workspace sidecar always uses loopback. The listener provides plain HTTP, so use the wildcard only on a network you control.

An installed provider program needs both `--enable-provider NAME` and `--provider-program NAME=/absolute/path/to/program`. Use the provider id from the catalog. Programs must be outside the launched workspaces. The server never looks for a program in a repository. Claude Code uses its own CLI sign-in. There is no Cowork field for a Claude subscription token.

### Allow downloads

`--allow-downloads` lets the server look after three things by itself. The desktop app always passes it to its own server.

| What | When |
| --- | --- |
| The managed runtime | Installed or checked in the background after the start. `cowork/runtime/diagnostics/read` has the progress. |
| Programs of enabled providers | Claude Code and Antigravity that are installed on this computer are used, or else downloaded before the first turn that needs them. Codex is only found, never installed. A `--provider-program` wins. |
| Facts about models | models.dev is asked at most once a day, and Google about the thinking levels of its new models if you enabled Google and saved a key. |

No program inside an approved workspace is ever used. `COWORK_DISABLE_RUNTIME=1`, `COWORK_RUNTIME_ALLOW_NETWORK=0` and `COWORK_MODELS_DEV_REFRESH=0` turn off a part of this. The provider settings show each program's version and can update it.

### Pair a phone

The regular startup has no phone endpoint. Pass `--mobile-h3 --mobile-h3-host 127.0.0.1 --mobile-h3-port 0` for a local test. To pair across your private network you must select a reachable numeric interface explicitly. The phone service speaks TLS over TCP, even though the existing flag says H3. It does not register a public tunnel in this mode. A startup failure stops both listeners. The desktop's private startup record contains a one-time invitation and the administration token. Keep these out of logs, browser pages and support reports. A paired phone starts without access to conversations or turns. Only the desktop can change the grants.

For an explicitly authorized relay, see [phone relay setup](mobile_relay/README.md). Use the [standalone test](mobile_relay_fixture/README.md) for a local rehearsal with a temporary authority, a simulated mobile client and no service account. The regular listener and the pairing fixture make no enrollment request.

Run the existing client fixture with the development binary built above. It checks both certificate pins, pairing, denial, enabling conversations, listing a new chat and revocation in a disposable home.

```sh
COWORK_TEST_SERVER_BINARY="$scratch/cowork-server" bun run test ./test/rust-server.mobile-h3.integration.test.ts
```

### Reconnect to a thread

Use `thread/hydrate` with `includeTurns: true` to read a snapshot, turns and `journalTailSeq` without changing subscriptions. The cursor is per thread. Send it as `afterSeq` in `thread/resume` on the new WebSocket. A positive cursor replays the events strictly after it, then follows new events. An absent or zero cursor attaches at the current head. Check `replayHealth` before using a suffix. If `snapshotRequired` is true, replace your view with a fresh hydration. Use `thread/unsubscribe` to stop following that thread on one connection.

The journal replays the resolution of a decision. A second client can answer only after it has subscribed to that thread and received the still-open request. The first answer settles it. A question waits until somebody answers it or stops the turn, also when nobody is connected. Questions of a subagent are declined when the socket that started them is gone. The workspace and provider reads use only the development profile and bundled catalog. No login or credential probe runs. Use `cowork/session/harnessContext/set` before the next turn, `cowork/session/model/set` for the local model and `cowork/session/config/set` for `maxSteps` (1 to 1000, usually 100). These changes persist in the separate home.

## Try the UI gallery

From `blood/`, run the shared UI kit in its own window:

```sh
blood run cowork-ui-gallery
blood run cowork-ui-gallery -- --list-pages
blood run cowork-ui-gallery -- --page controls --theme light --snap /tmp/gallery.png
```

The gallery depends only on `desktop_kit`, not on the desktop app. It shows every shared button, field, toggle, badge, notice, setting row, navigation row, activity indicator, icon and paint token from the same controls the desktop uses. Edit `desktop_kit/src/controls.blood` or `desktop_kit/src/theme.blood` and the gallery and desktop both pick up the change.

## Try the Blood desktop

For hot reload of the Blood desktop and Blood server together, run `bun run dev` from the repository root (see [Hot reload](desktop/README.md#hot-reload-bun-run-dev); `bun run dev:rust` switches back to the Rust desktop).

Build [the native application](desktop/README.md#build-and-launch) and its sibling server. A Blood CLI or desktop which starts its own server can pass the same `--enable-provider`, `--provider-program`, `--allow-provider-settings` and `--allow-downloads` options. `--enable-tools` opts into the full tool catalog. `--enable-mcp` permits the configured MCP servers. Each launch starts without those grants. A CLI attached to somebody else's process has no launch flags. Device access has its own control on the desktop settings page.

The [packaging check](delivery/README.md#try-a-macos-build) includes the CLI in the same local installation and tries an update and rollback in a fresh directory. This preview does not change the shipping launcher.

## Try the Blood CLI

Run these from the repository root on macOS. The sidecar and the CLI live in the same directory. The development server requires a separate home. Keep it outside your workspace.

```sh
command -v blood >/dev/null || export PATH="$HOME/.blood/bin:$PATH"
scratch=$(mktemp -d)
mkdir "$scratch/home" "$scratch/work"
(cd blood && blood build cli.main --dev -o "$scratch/cowork" --all-errors)
(cd blood && blood build server.main --dev -o "$scratch/cowork-server" --all-errors)
(cd blood && blood build release_tool.main --dev -o "$scratch/cowork-release" --all-errors)
"$scratch/cowork" --help
"$scratch/cowork-release" --help
"$scratch/cowork" --dir "$scratch/work" --home "$scratch/home"
```

Use `/tool-calling check` to see the current chat's effective provider, model and strategy. `/code-mode` and `/tool-search` change only the selected setting. The separate `/tool-calling status` command reads workspace defaults because `cowork/session/state/read` accepts a directory only.

In a script, pass one quoted prompt or pipe lines in. When the output isn't a terminal, a quoted prompt prints just the answer, and what the model thinks and does goes to the error output. The exit status is 0 if all went well, 1 if a turn or a command failed and 2 if the options are wrong. Nobody can approve anything for a quoted prompt, so what would ask is declined unless you pass `--yolo`.

In an interactive session Ctrl+C stops the reply, the question or the command that runs, and the session stays open. Elsewhere it ends the program, and the server saves the turn as interrupted. Use `/exit` to stop the CLI. To exercise the actual sidecar handshake, set `COWORK_TEST_SERVER_BINARY` to the absolute path of a server build when running `./check.sh test --pkg client --pkg cli` from this directory. Server tests supply their own temporary workspace and home. Packaging and manifest checks use offline fixtures. A successful manifest check says nothing about the performance or signing status of a deployed application.

## Try a provider for real

This asks a model a question, gives it a tool that adds two numbers, and prints each event with its time. It takes the key from the provider's usual environment variable, such as `TOGETHER_API_KEY`, and costs whatever the provider charges:

```sh
blood run live_turn.main -- together moonshotai/Kimi-K2.5
```

Add a question of your own as a third argument. Set `COWORK_LIVE_BASE_URL` to send it to another address, such as a model server on your own computer. `COWORK_LIVE_MANY=1` adds 20 more tools, so that the model has to look for the right one if the provider has a search.

Antigravity and Claude Code are programs. Give them an empty folder in `COWORK_LIVE_HOME`, where they keep their settings and work. They are installed there too, unless you have them already. `COWORK_CLAUDE_SDK_COMMAND` and `COWORK_ANTIGRAVITY_ACP_COMMAND` name another program. Without `ANTHROPIC_API_KEY`, Claude Code uses your own sign-in and your subscription:

```sh
COWORK_LIVE_HOME=$(mktemp -d) blood run live_turn.main -- claude-sdk claude-opus-4-8
```

## Change the built-in settings, providers or models.dev catalog

Blood can't embed files, so `config_core/embed.sh` writes `config/defaults.json`, `config/providers.json`, `config/models-dev.json` and the files in `config/models` from the repository root into `config_core/src/bundled.blood`. `prompts/embed.sh` does the same with `prompts/`, and `builtin_files/embed.sh` with `skills/` and `workflows/`. Run them after you change one of these files or run `bun run models:sync`. A test fails if you forget:

```sh
config_core/embed.sh
```

`drawing_fonts/embed.sh` writes Noto Sans into `drawing_fonts/src/noto_sans.blood` in the same way. The fonts come from the crate `ttf-noto-sans`, and the script checks them. A new checkout needs it once.

`desktop_kit/embed.sh` writes the interface's font, Inter, from `desktop_kit/fonts` into `desktop_kit/src/inter.blood`. Run it once in a new checkout, and again after you change a font.

## Change the protocol

The types in `protocol/src/` are the source of `crates/cowork-protocol/src/ws_jsonrpc_schema.json`. The Rust server, the doc checks and the TypeScript code generator all read that file, so change the types and regenerate it. From `blood/`:

```sh
blood build protocol_schema.main -o /tmp/protocol-schema --dev
/tmp/protocol-schema ../crates/cowork-protocol/src/ws_jsonrpc_schema.json
```

Add `--check` before the file name to see if it's out of date without changing it. CI does this.

A method is one line in an enum in `protocol/src/methods.blood`, and its params are a struct:

```blood
@wire.Methods(name: "thread/read") ThreadRead(ThreadReadParams),
```

`wire/src/json.blood` lists every attribute a field can have, such as `optional`, `non_empty` and `max_items`. They end up in both the schema and the decoder check (except where noted in `wire/src/json.blood`, such as `lenient` accepting `null` for missing optional fields, `non_empty` rejecting whitespace-only strings, and `Format.Uri`).

The `task/*` methods are the exception. Task mode is deprecated, so they have no Blood types and the generator copies them from the old file unchanged.

If you change the protocol, also bump `WEBSOCKET_PROTOCOL_VERSION` in `protocol/src/versions.blood`, `src/shared/protocol.ts`, and `docs/websocket-protocol.md`.
