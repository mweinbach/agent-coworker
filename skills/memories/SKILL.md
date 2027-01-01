---
name: memories
description: Use when the user asks to view, list, inspect, add, create, edit, correct, update, or manage long-term memories for the current chat or workspace.
---

# Memories

Use this skill for explicit memory-management requests. The goal is to keep long-term memory accurate without touching unrelated folders or inventing duplicate entries.

Use the conversation to resolve routine details and carry out the requested management action without asking for the same authorization again. Ask only when the intended memory or change remains materially ambiguous after inspection. User instructions override skill defaults within higher-priority instructions and enforced tool boundaries. If a tool limitation or an applicable rule blocks the request, identify it precisely; quote and name this `SKILL.md` when the rule comes from this skill. Report the result briefly.

## Workflow

1. Start with `manageMemory` action `list` to see the active folder, readable folders, paths, and summaries.
2. Use `manageMemory` action `read` before changing an existing memory.
3. Prefer `edit` when a relevant memory already exists. Use `create` only for a genuinely new durable fact, preference, or project note.
4. Keep memory bodies concise and factual. Do not store secrets, credentials, transient status, or speculative conclusions.
5. Use memory types consistently: `feedback` for user preferences or corrections, `project` for workspace-specific implementation context, and `note` for durable general context.
6. After any unavoidable manual memory file repair, run `manageMemory` action `refresh_index`.

## Calls

```text
manageMemory {"action": "list"}
manageMemory {"action": "read", "slug": "report-format"}
manageMemory {"action": "create", "name": "Report format", "type": "feedback", "description": "Reports are Word files with a one-page summary first", "body": "The user wants reports as Word files, with a summary of one page first."}
manageMemory {"action": "edit", "slug": "report-format", "body": "The user wants reports as PDF files, with a summary of one page first."}
manageMemory {"action": "delete", "slug": "report-format"}
manageMemory {"action": "refresh_index"}
```

- `slug` is the stable id of a memory, as `list` shows it. `edit` needs it. A `name` in an `edit` renames the memory, and fields that you leave out stay.
- `body` replaces the whole text. To add a line, read the memory and send the old text with the new line.
- `description` is one line that says what the memory is about. It is what a later chat sees first, so name the subject and the fact.
- When your tool has `scope`, `workspace` (the default) is for this project, and `global` for what holds everywhere, such as how the user likes to be answered.

## Boundaries

- Use `manageMemory` for list/read/create/edit/refresh. Do not hand-write Markdown memory files when the tool is available.
- Writes go to the active memory folder for this chat or workspace, unless you pass another `scope`.
- `(chats)` may appear as shared readable context from project workspaces, but do not try to write to it unless it is the active folder.
- Delete a memory only when the user asks to forget or remove it, and only that one. Read it first, and say which one you deleted. When a fact has changed, edit the memory instead. If your tool has no `delete`, the user can do it in the app.
- If `manageMemory` is unavailable, advanced memory may be disabled. Use the legacy `memory` tool only when it is present: `memory {"action": "write", "key": "report-format", "content": "Reports are Word files."}`, with `read`, `search` (`query`), and `delete` besides.
