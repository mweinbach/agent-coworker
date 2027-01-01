# Cowork desktop for Blood

This is the native desktop preview. The window and offscreen runner use the
same view, reducer and protocol adapter. The interactive path opens a Blood
`ui.app` window, starts a separate authenticated server for the chosen folder
and sends real requests through the shared client. Only explicit verification
and benchmark flags enter the deterministic fixtures. The interface uses native views and the sidecar protocol. Provider sign-in
flows open the system browser only when selected.

## Build and launch

From the Blood workspace, after updating the toolchain and packages, run

```sh
command -v blood >/dev/null || export PATH="$HOME/.blood/bin:$PATH"
out=$(mktemp -d)
blood build desktop.main --dev -o "$out/cowork-desktop"
./check.sh test --pkg desktop
./check.sh lint --pkg desktop
```

Pass `--release` instead of `--dev` when measuring UI performance or keeping a preview build (`blood build` defaults to `--release`; `--dev` reuses `blood test`'s object cache).

### UI gallery

The desktop UI elements come from the shared `desktop_kit` package. To work on them in isolation, run the gallery from `blood/`:

```sh
blood run cowork-ui-gallery
blood run cowork-ui-gallery -- --page theme --theme light
blood run cowork-ui-gallery -- --page buttons --theme dark --snap /tmp/gallery.png
```

The gallery shows every shared control, token, icon and activity indicator in dark or light theme. `cowork-ui-gallery --list-pages` prints the page keys. It imports `desktop_kit`, not `desktop`, so only the shared kit is compiled.

### Hot reload (`bun run dev`)

From the repository root, `bun run dev` builds and runs this Blood desktop (`desktop.main`) and its
Blood server (`server.main`) instead of the Rust app (`bun run dev:rust`, or `bun run dev -- --rust`,
keeps the Rust Rune loop):

- **Backend-only edits** rebuild `server.main` (one Blood build at a time) and signal the running window over `instance.activate` (`action: "restart-server"`) to call `restart_when_quiet()`. Sidecars restart in place once chats are quiet; the window stays open and unsent drafts stay in memory.
- **Desktop or shared-package edits** rebuild `desktop.main` and send `action: "restart"`, which stores preferences and goes through `.Quit` (unsaved work still gets its confirmation prompt). When the old window closes, the dev runner opens the new binary with the same `--home`, so drafts, preferences, the open chat and the open files return.
- **Asset edits** (`config/`, `prompts/`, `skills/`, `workflows/`, `blood/desktop_kit/fonts/`) re-run the matching `embed.sh` before rebuilding, and manifest edits recompute the package dependency graph.
- **Scene and headless runs** pass Blood desktop arguments straight through and re-run after every rebuild:

  ```sh
  bun run dev -- --scene chat-demo --theme dark --size 1260x820 --snap /tmp/scene.png --tree /tmp/scene.json
  bun run dev -- --dir /path/to/project            # interactive window on an explicit workspace
  bun run dev -- --home /tmp/blood-dev-home --dir /path/to/project
  ```

`--scene`, `--list-scenes`, `--scene-test`, and `--bench` skip building and watching `server.main` unless `--build-server` is passed. Builds and scene runs keep running through compile errors and retry on the next save; closing an interactive window normally exits the dev runner. Useful flags: `--no-server-watch`, `--no-build-server`, `--build-server`, and `--release` (default builds pass `--dev` to reuse the object cache).

The workspace registers `desktop` alongside `client` and `updater`. Public
platform dependencies include `pdf`, `ui`, `ui.app`, `ui_desktop`, `ui.tokens`. The generated graphics renderer also
uses the upstream `svg` package, which depends on `color` and `xml`. They
come from the same package checkout and require no runtime plugin. Keep the UI
host and callback permissions local to the direct dependencies in the manifest.

For interactive use supply a trusted server executable and a dedicated writable
home directory. The server defaults to the `cowork-server` executable beside the desktop
binary, with an `.exe` suffix on Windows. The server flag takes priority over
`COWORK_SERVER_BINARY`. The owned desktop process receives
`COWORK_DESKTOP_PARENT_MANAGED=1` and shares the window's lifetime.

```text
cowork-desktop [--dir ABSOLUTE_PATH] [--quick-chat | --utility | --thread ID] [--home DEV_HOME] [--server ABSOLUTE_PATH]
```

The preview starts with provider access off. You can grant access to one provider
in guided setup or **Settings → Models → Set up providers**. Review the access
request, then confirm it to restart the workspace server. The grant
applies to the projects you choose, and later launches keep
it until you disconnect the provider. A provider with a saved key stays allowed too.
`allowed-providers.json` in the desktop's home has the list and the programs you
picked, and no keys. A custom server uses
only its launcher settings.

Both native clients accept `--allow-provider-settings` for local sign-in controls, `--enable-provider NAME` for each allowed model source, `--enable-tools` for the full catalog and `--enable-mcp` for configured servers. `--provider-program NAME=/absolute/path` additionally binds a CLI executable to an already enabled provider. The server rechecks every selected path. Without one, the server uses an installed program or downloads it, see [Allow downloads](../README.md#allow-downloads). Selecting an executable does not sign you in. The Claude Code CLI owns its own sign-in. Remote access is a separate, per-connection confirmation on the settings page. It starts on loopback and requires a new grant to bind a chosen LAN address.

An unspecified home uses
`COWORK_HOME_OVERRIDE`, then `~/.cowork-blood-desktop`. The `cowork` command uses the same home, and
without launch flags the providers, tools and memory mode that you allowed in the app. Only one of them
can use a home at a time. Project history, theme and a small preference allowlist live in
`desktop-preferences.json` inside that directory. The server owns transcripts, provider
state and models. One process has one main window and any number of small ones:
quick chat, a single chat and the overview. They share the main window's server.
Switching projects restarts it. Keep each profile isolated while comparing different builds.

### Coming from the Rust app

If `~/.cowork` holds the data of the Rust app, the welcome guide and **Settings → Chats** offer
to bring it over. The server then copies the chats, saved keys, MCP servers, skills, plugins, memories
and settings before it starts to serve, and the app adds the projects and the theme. What this home
already has stays as it is, so you can do it again later to get newer chats. The Rust app keeps
everything and still works. You sign in again where a browser sign-in was used, such as Codex or some
MCP servers, because such a sign-in can't be shared by two apps. Backups, downloads and paired phones stay behind.

The app starts its server with tools and MCP servers allowed, and with memory
on `auto`. The switches in Settings decide: Tools for all chats, Enable MCP
tools for each folder, and Memory in chats. Pass `--memory review` to approve
each write first, or `--memory off`. Commands still ask before they leave
the sandbox. Provider access is never on by itself.

## Choosing a project

### First launch

A fresh profile opens **Welcome to Cowork** over New chat. A profile from
the earlier folder picker also gets the guide once. **Get started** walks
through five pages.

1. Review where the assistant works and what the guide will do.
2. Pick a workspace. Use **Choose folder** or choose a recent project. On Linux
   that opens zenity, kdialog or yad. If none of those is installed, or no
   display is available, use **Type a folder path**. Wait for **Ready**. The
   server starts in that folder.
3. Expand a provider. Review its access, then follow the connection steps.
   Closing the dialog never accepts a grant. Settings can reopen the provider
   page on its own later, including from a quick chat.
4. Confirm the default provider and model and review MCP servers and Backups.
   The preview checks the effective project settings after saving each change.
5. Open a blank chat or choose a suggestion. A suggestion fills the editable
   composer. Only Send starts the turn.

**Not now** asks before dismissing an unfinished guide. Choose **Skip for now**
to enter New chat without choosing a folder or signing in. **Settings → General → Restart setup** reopens the guide. The preview remembers a dismissal or
completion across restarts. If interrupted, the guide asks you to confirm the
folder again before resuming. No pending sign-in is saved.

### Chats, projects and Files

A fresh profile starts without a project, a sidecar or a provider connection.
Type a draft, open **Settings** or add a folder under **Projects**. Starting a
quick chat, opening Chats or asking for the model list creates or reopens an
isolated chat folder in the preview profile. A random folder ID lets you
revisit those chats across launches. The folder stays out of Recent projects.
Cowork never opens the working directory simply because the window launched
there.

**Add project folder…** opens the system folder chooser. The project list also
accepts a full path. Each project has its own chats, drafts and files. A right
click on a project reveals it, moves it, shows its archived chats or removes the
shortcut without deleting any files or history. A right click on a chat pins,
renames, archives or deletes it, moves it to a section or opens it in its own window.
The button at the right end of the title bar opens the column with the **Files**,
**Context** and **Sources** tabs. It stands beside the chat, or lies over a window
narrower than 720 points. A file opens in a tab of its own, which can fill the
window. All tabs have the same width: the column gets wider when the first file opens
and stays so until the last one closes. A right click on a file attaches, renames or reveals it. Choosing files for starter
ideas only uses filenames. It never attaches their contents.

To bring files or folders from elsewhere into a project, drop them on the **Files**
tree. They are copied into the folder below the pointer, or into the project folder
when you drop them below the rows. **Add files…** and **Add folder…** in the **+**
menu above the tree and in the menu of a folder do the same with the file chooser.
Nothing is replaced: a taken name gets a number, as in `notes 2.md`. Links are left
out, and `.cowork` and Cowork's own folder are refused. One go copies up to 20,000
files and folders or 10 GB. A longer copy shows its progress and can be cancelled.
Each item arrives whole or not at all.

**Sources** lists the pages that a reply cites, not all that a search returned. The
prompt asks for them in a `<sources>` block at the end, which
`src/named_sources.blood` takes out of the reply. Citations of the provider and links
in the text count too. A closing "Sources" heading with nothing but links below it is
taken out the same way, so older chats look alike.

An agent goes on when you open another project. Its folder then stays open next
to the new one, and its chats show in the sidebar when they work, ask something
or are done. Go back to answer. Two folders that share files can't be open at
once while an agent works in one of them.

An explicit `--dir` selects that folder. Otherwise automatic startup can reuse
the current directory only if the desktop profile already remembers it. Use Settings → Privacy
to change startup, clear recent folders, stop recording folder paths, control
turn alerts or save a local diagnostics report. These actions leave project files and chats alone.
The report contains activity counts. It omits provider replies, file paths,
secrets and message content.

The next launch goes back to where the main window was left: the open chat, also
one without a project, the right column with its tabs and files, and the folders
unfolded in the tree. The file that was on the screen opens beside the chat, and
the others load when you click their tab. A chat that was deleted or archived in
the meantime gives way to New chat, which takes over its draft. Missing files are
left out. After a crash the tabs return, but no file opens before you click it.
`desktop-session.json` in the desktop home holds only IDs, a title and paths. Turn
this off with **Reopen the last chat and files** in **Settings → Desktop**.

Files and the open document follow changes made outside Cowork, by another
program or by an agent's command. A document with unsaved changes is only
compared with the disk. If the file there is another one, the editor says so
and your changes stay. A file that was moved or deleted stays open with a
notice. Tabs that don't show are read again when you return to them.

The editor of a Markdown file has buttons for headings, bold, italic,
strikethrough, code, links, lists, checklists and quotes. They show the format
at the cursor, and the same choices are under Format in the context menu. Enter
continues a list or quote and ends it on an empty item, Shift Enter breaks the
line without that, and Tab and Shift Tab nest a list item. An address pasted
over selected words turns them into a link.

A chat gets its name from its first message. With a provider that uses an API
key, a small model writes a better one a moment later. Cowork never replaces a
name that you typed.

You can leave a chat while it works and use another. Its turn goes on, also when
the window loses the server for a moment, and the chat shows the rest when you
come back.

### Asking about an open file

The chat knows which file is open beside it, where you are in the file and what you
selected, so "make this shorter" is enough. It hears this with each message, and
the message box doesn't show it. The app saves your changes to the file before
the message goes out. If the chat is busy, the message joins the running turn.

### When the assistant shows you a file

Ask to see something, and the assistant can open the file beside the chat and select
the place: a page or passage of a PDF or Word file, cells of a workbook, a slide,
or lines of a text file. The keyboard stays where it is, so you can keep typing.
If you are busy elsewhere, such as typing in another file or presenting, nothing
moves and a notice offers a Show button. If you are in another chat, the file opens
when you come back. Only the desktop app can do this. From the command line or a
phone, the assistant tells you the file and the place instead.

### Copying and pasting with formatting

What you copy in a Word document or a workbook goes on the clipboard with its
formatting, so that other programs keep it. Pasting from a browser or another
office program keeps formatting too:

- A Word document takes headings, lists, tables, links and pictures that came
  with the copy. Pictures that are only on the web are left out, with a note.
- A workbook takes tables with their colors, alignment, borders, merged cells
  and links. Other text comes in as plain values.
- A slide gets a text box, a table for each table and a picture for each
  picture. Fonts and sizes stay those of the presentation. While you type in a
  shape, only the text goes in.

Paste as plain text, or paste values only, to leave the formatting out. Where
the formatting doesn't fit, the text is pasted alone. Under Wayland, copies go
out as plain text and pasting with formatting needs `wl-paste`.

## Defaults for new chats

Settings → Project defaults reads the effective configuration of the project.
Each button changes a single property. After saving, the desktop loads the settings
again to show the sidecar’s actual selection. The tool strategy, code mode,
deferred tool search and maximum concurrent agents affect future conversations
and do not grant a model more access. Reset tool calling to remove all three
tool preferences at once.

Choosing a model for an open chat affects just that chat. Choosing a model
on an empty composer sets an explicit desktop override for new conversations.
Clear the override in Project defaults to follow each folder’s model. Changing
a display preference or visiting a saved chat never promotes its model.

## Chats, backups and usage

**Chats** imports conversation exports from the current project. Choose a source
and a path relative to that project. Cowork checks the selected files, previews
the matching chats and validates the destination folder. Review the selected
rows before confirming. Existing imports are omitted on the next preview.
Changing a source or reconnecting invalidates the review. If the connection
drops during import, reload chat history before trying again. The desktop never
searches personal account directories for an export.

**Backups** lists project history, including snapshots of chats that were
removed. Open a saved chat to create a checkpoint. Select a checkpoint to
inspect its file changes. The restore and delete confirmations identify the
chosen project, chat and checkpoint. Changing the selection invalidates the
review. Restoring changes workspace files. Save local edits and finish active
turns first. Turning off the project default keeps existing snapshots visible.

Automatic backups start off. Turn them on only for a project whose contents
you want to keep in local history. Each chat can override the project default.
For an eligible top-level chat, Cowork saves the original contents before
running the first turn with backups enabled. After a successful turn it saves
a checkpoint if the project differs from the latest snapshot. Replays,
failed turns, interruptions and child agents never add a completion checkpoint.
Use Refresh to see changes made by another client.

Snapshots can contain private data, including text inside ordinary source files.
Automatic capture skips a busy project, an unsafe path, a nested repository,
a protected file such as an environment file or a tree that exceeds the
[archive limits](../harness/src/backup_archive.blood). The chat can still finish.
Check the history before relying on a backup. Use a manual checkpoint when
you need a specific version, even if its contents have not changed.

**Usage** shows the latest reported token and cost totals for a chat. The project
summary includes up to 16 recently opened root chats in this connection.
Unavailable prices stay unknown. To change a limit, open a saved root chat
and set a USD warning or stop amount. Removing a limit has no effect on
the other threshold. The server owns the budget. A stopped chat stays paused
until the sidecar confirms the change. No settings page needs a model turn.

### Check the live settings routes offline

From the Blood workspace, point both test switches at a freshly built Blood
sidecar you trust. The optional transport checks use fresh project folders,
separate profiles and synthetic data. No account or real project is required.
Backup restore and deletion are tested with synthetic frames. The transport
check writes only temporary fixtures and inspects differences.

```sh
(
  set -eu
  command -v blood >/dev/null || export PATH="$HOME/.blood/bin:$PATH"
  scratch=$(mktemp -d)
  trap 'rm -f "$scratch/cowork-server" && rmdir "$scratch"' EXIT
  blood build server.main --all-errors --dev -o "$scratch/cowork-server"
  COWORK_TEST_SERVER_BINARY="$scratch/cowork-server" \
  COWORK_DESKTOP_BACKUP_TEST_SERVER="$scratch/cowork-server" \
  BLOOD_NO_VERDICT_CACHE=1 \
  ./check.sh test --pkg desktop --engine native --timeout 540 --all-errors
)
```

## Phone access

Open Settings and choose Remote Access. Review the selected project, address and device permissions. Registration is off by default. The direct listener can be restricted to this computer or a private network. A phone starts without any project grants. Confirm only the permissions the device needs. Hide a QR when finished and revoke a device to end its active access.

For a separate, one-session relay choice, pass `--allow-phone-relay NAME=HOST` at launch and confirm the specific service and public hostname in Remote Access. The flag alone does not register a tunnel. See [pair a phone through a relay](../mobile_relay/README.md) for lifetime, network disclosure and the offline test.

## Windows, menus and the tray

Drop files on a chat, or paste them. A picture on the clipboard, such as a
screenshot, attaches as well. A supported file of the project goes along by its
path. A folder or another file of the project puts its path into the message.
Files from elsewhere stay in memory until you send them, and dropping them on a chat
writes no copy into the project. Drop them on the **Files** tree to copy them there. A picture over the limit gets smaller, and source code goes along as text.
Dropping a folder where you choose a project opens it.

The main window opens where it was, at the same size and maximized if it was.
`window-state.json` in the home directory keeps this. A window that no screen shows any more
moves to one that is there.

Each home runs one copy. Starting another brings the first to the front, and
passes on `--dir`, `--thread`, `--quick-chat` and `--utility`. Use another
`--home` to run two at a time.

macOS has the menus in its menu bar. On Windows and Linux the first button of
the title bar opens them, and so does F10. F11 fills the screen. The tray icon
opens a quick chat, a new chat or the window, and quits. Turn it off in **Settings →
Desktop**.

On macOS closing the main window hides it, and chats go on working. Nothing is lost, so
it doesn't ask. The Dock icon, the tray icon or a menu item brings it back, and Command Q quits.
With turn alerts on, a hidden window tells you about questions and finished turns.
On Windows and Linux closing the main window quits.

On Linux the window needs X11 or XWayland for drops and for its position. Under Wayland it
only remembers its size. Pasting pictures and files there needs `wl-paste`, and
the tray icon needs a desktop that shows StatusNotifier icons. Links and folders open
with `xdg-open`, and turn alerts need `notify-send`.

## Interaction

The assistant edits files in the open project without asking. It asks before it changes
anything outside, and before it runs a command without the sandbox. See
[the setting that asks about every file](../README.md#try-the-local-server).

If a tool fails, **Ask to retry** on that step starts a new model turn.
Cowork checks whether the step still makes sense and can ask for permission
again. This sends the failed step's ID. It leaves your draft and queued
attachments untouched. The server checks the saved inputs and the outcome
before it accepts a retry. It can refuse an incomplete, uncertain or already
resolved attempt. The button requires tools and a server that advertised
`toolRetryLineage` at connection time. Older servers keep the ordinary feed.

**Retry** on the last error of a chat picks up the whole turn. If steps failed
since your last message, Cowork reconsiders up to 16 of them together and leaves
out those you declined. If the server won't reconsider them, Cowork asks the
model to continue from where it stopped. Otherwise the message goes out again with its files, skills and plugins. A command runs as a
command again, and tools stay off if you turned them off. The retry also says
which file is open and saves its changes first. Files come from the copies that
the server saved in the project's `uploads` folder. If one is missing, Cowork
says so and sends nothing. An unchanged copy of the failed message in the box
goes away once the retry starts, and a newer draft stays.

A turn that was stopped, or that failed without an error message, gets a bar
above the message box, also after a restart. **Continue** asks the model to go
on from where it stopped, and **Start over** sends the message again. If the
model hadn't begun, the bar offers **Retry**. When a continued turn ends early
too, **Start over** still sends your original message, and **Retry** on its
error continues again.

* **New chat** shows starter suggestions, a workspace switcher and the message
  composer. Pick a folder with **Add project folder…** or open **Chats** to
  return to quick conversations. Open the palette for File commands, recent
  projects and chat actions.
* Text selects as in any Mac app, in the message box, other fields, the chat,
  cards, dialogs and settings: drag, click twice for a word or three times for a
  paragraph, and copy with **⌘C**. Shift and a click make a selection in the
  chat longer, and a drag to the edge scrolls.
* A message that you send while a turn works steers it, and the server reads the
  skills and plugins that it names. Files go along, with or
  without words. They are read or copied first, and until then the message stays
  in the box. If the turn ends before that, it stays there. If the turn ends
  before the model takes a sent message, **Retry exact message** sends it again
  with its files and leaves your newer draft alone.
* Such a message stays with its chat. If you open another chat or project before
  the model takes it, Cowork keeps following it, and when you come back it is
  either still on its way or offered again. Forking a chat or leaving one keeps
  a message that wasn't sent in that chat's draft. Closing a small window, or
  opening its chat in the main one, hands these messages to the main window.
* If the connection is lost while such a message is on its way, Cowork looks for
  it in the chat after reconnecting. A message that the model took is cleared,
  and only one that is missing is offered again. For a chat in the background
  this happens when you open it.
* While a turn works through a plan, a slim bar above the message box names the
  current step and counts the finished ones. Click it to see them all. It goes when
  the turn ends. The **Context** tab keeps the plan.
* The sidebar lists pinned chats, projects, their sections and chats, and those that
  need an answer. Drag its edge to make it 210 to 420 points wide. Narrow windows open
  it as a drawer. The palette and the search lie over the window and take the arrow keys and Enter.
* The transcript uses a virtual list with bounded history, streaming deltas,
  tool and reasoning details, Markdown, copy actions, and a reader for longer
  messages. The UI indicates when the retained feed hits its display budget.
* Drafts belong to a thread. Press Enter to send or use the send button. Use `/` to browse commands and `@` anywhere in
  the message for skills and plugins. The menu matches names, display names and descriptions. A choice made before any
  other text becomes a card above the message. Inside other text the name is completed in place, and the server reads it
  there. When nothing matches inside other text, the menu stays closed and Enter sends. Click a mention in a sent message
  to see what it is and open its details. Select project files from the composer or file browser. Send reads
  the chosen files in order, up to eight files of 1.5 MiB each. Small payloads
  travel inline. Larger payloads use workspace uploads. Cancel drops any
  outstanding replies. Copies already saved in the workspace stay there.
  Retrying a failed send reuses its original bytes until you change the selection.
* Older and Newer move through project history 200 chats at a time. Search
  filters the current page. Browsing preserves the active chat and its draft.
* Approval and question controls bind to one thread, request and live ticket.
  Up to 16 outstanding decisions are held in arrival order. A submitted item
  waits for `serverRequest/resolved` and cannot send twice. Terminal turn events
  invalidate unanswered tickets. Unsafe or oversized approvals fail closed.
  Selecting an answer fills the reply field so the full text can be checked.
* Settings and onboarding use the current server's provider catalog, sign-in
  options, model choices and workspace capabilities. Unsupported server operations
  surface the server's error. Opening a provider page or reading a credential
  file takes a user action. Neither action runs in a scene or projection test.
* The file browser reads workspace entries and bytes over authenticated requests.
  The document worker handles bounded previews and packaging work. A changed
  document stays in memory until explicitly exported. Page Preview lays out
  the current Word, Excel or PowerPoint document, including unsaved edits.
  Move between pages, zoom or fit the page, then use Back to editor.
  Unsupported layouts keep the editable view available. Save Copy requests a new
  destination, preserving the source and refusing an existing path. Dirty edits,
  open requests and pending turns participate in the close and project guards.
* A generated component is evaluated only after an explicit open. Its limited
  controls, retained state and supported SVG content render in Blood. Its event
  handlers cannot invoke arbitrary desktop actions or sidecar methods.

The primary modifier here is Command on macOS. Platform support for native
shortcut translation, clipboard, chooser and notification services depends on
the installed Blood host.

| Keys | Action |
| --- | --- |
| Command N, Shift Command N | New chat, quick chat |
| Command O, Shift Command P, Command R | Choose folder, manage projects, refresh |
| Command K, Shift Command F | Open the palette or search chats |
| Arrow keys, Enter, Command 1–9 | Navigate and open filtered results |
| Command B, Shift Command B | Sidebar or the column on the right |
| Shift Command Space | Quick chat from any app, on macOS and Windows |
| Command comma, Shift Command K | Settings or tools |
| Shift Command O | Attach a project file |
| Command Enter, Command period | Send or stop the current turn |
| Command S, Shift Command S | Save an edited copy |
| Command E | Edit a text file or go back to its preview |
| Command B, I, K in Markdown | Bold, italic, link |
| Shift Command X, 7, 8 in Markdown | Strikethrough, numbered list, bulleted list |
| Option Command 0–3 in Markdown | Normal text or a heading |
| Command Z, Shift Command Z, Command Y | Undo or redo document edits |
| Command equals, minus, zero | Size of the whole window, or of a maximized preview |
| Escape | Exit a reader, dismiss a message or leave a secondary screen |
| Command W, Command Q | Request close through the unsaved-work guard |

## Verification without showing a window

The following checks use generated example data, offscreen native scenes and
the same controls as the desktop. They neither open a project nor contact a
model. Each snapshot and semantic tree describes the same frame. Semantic trees
include labels, roles, bounds and stable node identifiers.

```sh
app="$out/cowork-desktop"
"$app" --list-scenes
"$app" --scene-test
"$app" --verify-window
"$app" --scene chat-demo --theme dark --size 1260x820 --snap "$out/chat.png" --tree "$out/chat.json"
"$app" --scene queued-decisions --theme light --size 490x680 --snap "$out/choices.png" --tree "$out/choices.json"
"$app" --bench streaming --frames 120
"$app" --ui-perf --check > "$out/ui-perf.jsonl"
"$app" --ui-perf --gpu --case open_thread --items 1000
```

`--verify-window` opens a native headless host, interrogates semantic nodes
and routes palette, arrow, Escape and new-chat keyboard input through the
window session. `--scene-test` runs all named scenes at wide and compact sizes,
checks stable semantic IDs and requires the idle frame to settle. A named
scene can be captured at another size for an independent visual review.

`--scene-test` also fails when a button label is off centre, a button has no
background or accessible name, an icon name is unknown, or a control lies under
the macOS window buttons. Add `--chrome` to a capture to draw those buttons.

Icons come from Lucide. Edit the list in `desktop_kit/make-icons.mjs`, then run
`bun blood/desktop_kit/make-icons.mjs` to regenerate `desktop_kit/src/icon_paths.blood`.

`--monkey SCENE SEED STEPS [log]` plays random clicks, drags, keys, text and new
window sizes in a scene, all from the number SEED, so that whatever breaks can be
tried again. With an open file it also undoes and redoes everything now and then,
and opens what it would save. Beside the scenes it knows the texts
`edit-markdown`, `edit-code`, `edit-windows`, `edit-empty` and `edit-wide`. It
prints the first thing that is wrong. `log` lists every step.

`--list-scenes` names all scenes, such as `chat-demo`, `settings-models`, `word-editor` and
`sheet-view-pivot`. Every active Rust screen has at least one. The deprecated
durable Tasks view is left out.

`--ui-perf` plays the 18 cases of Rust's `ui_perf` benchmark: the same chats, sizes, clock and number of
steps, in a 1280 × 820 offscreen window at 2× with the real fonts. Each case prints one JSON record. `median_us`,
`p95_us`, `p99_us` and `max_us` are the time of one step on the CPU: the event, the drawing and its layout.
`settle_us` is how long it takes until nothing moves any more.

| Option | Use |
| --- | --- |
| `--case NAME` | Only this case. Repeat it for more. |
| `--items N` | Messages in the long chats, 10 to 2,000. Rust uses 400. |
| `--times N` | Play each case N times, for a profiler. |
| `--gpu` | Draw each frame on the GPU too, and add `gpu_` and `total_` times. |
| `--check` | Exit with 1 when a case misses the limits of the reference. |
| `--snap DIR` | Save a picture of the last frame of each case. |

```text
open_thread switch_thread streaming typing
scroll settings resize idle
streaming_burst sidebar_toggle inspector_toggle resize_breakpoints
typing_while_streaming scroll_full_history overlays canvas_and_previews
idle_with_bg_activity streaming_ui
```

### Compare the UI with the reference

Both programs play the same steps on the same chats, so their numbers can be
put side by side. Run them in turns on one machine, in an empty home, and take
the median of several runs:

```sh
HOME="$scratch/os-home" cargo bench -p cowork-desktop --bench ui_perf
HOME="$scratch/os-home" "$app" --ui-perf
```

The median of seven runs in turns, on an Apple M5 Ultra with macOS 27.4, on 2026-12-25.
Other builds were running, with a load of 30 to 55 on 36 cores. Times are CPU
milliseconds for one step, with 400 messages in the long chats.

| Case | Rust median | Blood median | Rust p95 | Blood p95 |
| --- | --- | --- | --- | --- |
| `open_thread` | 2.28 | 2.27 | 12.12 | 6.10 |
| `switch_thread` | 2.43 | 2.34 | 3.64 | 3.81 |
| `streaming` | 1.06 | 0.51 | 2.65 | 0.76 |
| `typing` | 0.84 | 0.47 | 2.18 | 0.72 |
| `scroll` | 0.61 | 0.55 | 1.74 | 1.27 |
| `settings` | 2.25 | 0.30 | 3.16 | 0.39 |
| `resize` | 1.06 | 0.31 | 1.55 | 0.41 |
| `idle` | 0.01 | 0.00 | 0.01 | 0.00 |
| `streaming_burst` | 1.43 | 0.62 | 2.55 | 0.83 |
| `sidebar_toggle` | 0.61 | 0.30 | 1.18 | 0.41 |
| `inspector_toggle` | 0.63 | 0.56 | 1.48 | 0.82 |
| `resize_breakpoints` | 1.51 | 0.29 | 3.91 | 0.42 |
| `typing_while_streaming` | 1.80 | 0.71 | 6.16 | 0.93 |
| `scroll_full_history` | 0.85 | 0.56 | 1.63 | 0.81 |
| `overlays` | 1.59 | 0.63 | 5.41 | 1.59 |
| `canvas_and_previews` | 3.81 | 0.46 | 14.82 | 1.29 |
| `idle_with_bg_activity` | 0.01 | 0.09 | 0.01 | 0.09 |
| `streaming_ui` | 1.04 | 0.49 | 3.39 | 0.78 |

Blood's median is as low or lower in every case but `idle_with_bg_activity`. There
Blood redraws the moving mark of the busy chat, which takes about 1% of a frame at 120 Hz.
Its p95 is higher in `switch_thread`, by 0.17 ms.

Keep these differences in mind:

* Blood's time to open a chat includes taking the server's JSON apart. The Rust
  fixture has the chats in memory.
* The sidebar and inspector cases have fewer steps in Blood, as its panels come to rest sooner.
* In `canvas_and_previews`, Blood opens a real deck and Rust shows pictures of
  slides. Blood has no grid of slides.
* Rust's `streaming_ui` stops at its last check. It looks for **Enlarge
  visualization**, which the Rust app shows on pictures only, while the
  report has a chart. We measured it with that one check taken out.
* With `--gpu`, Blood waits until the GPU is done and Rust does not, so the
  totals of the two can't be compared. Handing a frame to the GPU takes Blood
  0.2 to 0.6 ms. With that included, opening and switching chats, typing, scrolling and
  the inspector took Blood 0.1 to 0.9 ms longer than Rust in that mode.

### Pages in the chat

What the agent makes with `html_render`, such as a page or a 3D scene, shows
live in the chat on macOS, right below the step that made it. It's as tall as
all of its content, so it never scrolls by itself: the wheel over it moves the
chat, and only a sideways gesture goes to the page. A page can't reach the
local network, and a link in it asks before it opens. On Linux and Windows a
card opens the page in the browser.

`native_shell/smoke.sh` tries the web view in a real window on a Mac.

### Reading a chart

Choose **Enlarge visualization** as soon as the chart in a report has arrived.
Cowork opens a snapshot with the title, target, series, category labels and
values. The labels sit above the bars so the numbers remain readable in narrow
windows. A single line series uses the same view as a bar series. Scrolling
the chart leaves your place in the conversation alone. Back or Escape returns
to the conversation. An incoming approval closes this reader.

Choose **Copy chart data** or press Command-C to copy the JSON for just that
chart. Opening the reader does not execute anything or copy any data. It needs
no provider, network, tool call or interactive preview. Unsupported charts
keep their source, so their original information stays available.

### What streaming UI measures

A release report uses four complete `ui` fences at the start of an agent message. Cards, metric summaries and a single numeric series become native controls as each fence closes. Later text remains live. Finalization replaces the temporary prefix with Markdown and keeps the same labels and values. An unrecognized block retains its source. A report never executes code in the transcript. Other supported interactive programs still require a preview click.

The `streaming` and `streaming_ui` cases feed 150 separate JSON-RPC deltas through the client decoder. Both verify the entire text at the end of the run. The report case also checks the summary, three metrics, seven chart points, a warning and the actual expand control after timing. The [comparison with Rust](#compare-the-ui-with-the-reference) has the times of both.

## Opt-in transport integration

`--verify-loopback` requires two new, empty, distinct, absolute scratch
directories, an absolute server path and an isolated loopback Responses API
fixture. Use an empty environment with a dedicated temporary OS home, no provider
credentials, no real projects and no shell runtime. The fixture must emit
streaming text deltas and an assistant message containing `Hello`. The check
starts its own sidecar. It lists and previews a local file, dispatches the send
shortcut, verifies ordered streaming and the reloaded thread, and fails on any
approval request. It also exercises profile persistence, abnormal-exit recovery
and edited document copy round trips without a file picker.

```sh
scratch=$(mktemp -d)
mkdir "$scratch/os-home" "$scratch/project" "$scratch/data"
env -i PATH="$PATH" HOME="$scratch/os-home" TMPDIR="$scratch" \
  COWORK_DESKTOP_TEST_FOLDER="$scratch/project" \
  COWORK_DESKTOP_TEST_HOME="$scratch/data" \
  COWORK_SERVER_BINARY="$out/cowork-server" \
  COWORK_DISABLE_RUNTIME=1 COWORK_RUNTIME_ALLOW_NETWORK=0 \
  OPENAI_BASE_URL="http://127.0.0.1:45878/v1" "$app" --verify-loopback
```

Start the fixture separately and use its own port in that command. The test
will create files in the scratch directories. Keep the same binary, fixture,
OS, workload and keyboard path when checking a second server. Allocate a fresh
pair of directories for each run.

## Scope of the preview

* The native scene runner delivers synthetic input to the real event handler.
  It does not exercise a visible window manager, an assistive-technology client,
  the system clipboard, a live login, desktop notifications or signed installations.
* Word, Excel and PowerPoint files open in full editors. The list at the top of
  `src/lib.blood` says where they differ from the Rust app. Generated controls and
  graphics use a bounded subset of the available formats.
* The local diagnostics export contains operational counters. An advisory
  marker detects a prior unclean exit. There is no automatic crash upload or
  native stack unwinder. Developer builds use `packaged: false` in the updater config.
  Packaged configuration, a trusted release key and OS integration belong to
  the release build. A local manifest alone cannot enable unsigned updates.
* Completion of the headless checks does not establish cross-platform window
  behavior or an opt-in public release.
