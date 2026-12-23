# Code mode and tool search in Blood

This is the plan for how a model reaches Cowork's tools in the Blood version. [Tool Calling](harness/tool-calling.md) describes what the Rust version does today.

## The rule

**In each turn there is one way to find tools.** If the model writes code and that code can look for tools itself, nothing else offers a search. A provider's search only stays next to code that can't search.

Rust chooses code mode and tool search separately, so they overlap:

- Google, Bedrock, the Chat Completions providers, Claude Code and Antigravity get `toolSearch`, `toolCall` and `codeMode` in the same request, and `codeMode` has a search of its own. The system prompt explains both.
- GPT-5.4, GPT-5.5, Claude Haiku 4.5 and OpenRouter get the provider's search and `codeMode` for the same tools.
- Codex gets `toolSearch` and `toolCall` inside its own code mode, which already finds tools.

## Who does what

With both settings on, which is the default:

| Model | Runs the code | Finds tools |
|---|---|---|
| OpenAI, GPT-5.6 and later | OpenAI | OpenAI's `tool_search`, before the program starts |
| Anthropic, Claude 4.5 and later but not Haiku 4.5 | Anthropic | Anthropic's tool search, before the code starts |
| Codex | Codex | Codex |
| Claude Code, Antigravity | `codeMode` | The code, with `tools.search` |
| Everything else: older GPT and Claude models, OpenRouter, Google, Bedrock, Chat Completions, servers we don't know | `codeMode` | The code, with `tools.search` |

`codeMode` is Cowork's own and runs on psychoscript.

What decides it, in this order:

1. **Codex** gets all of our tools and does the rest. Its models from GPT-5.6 on always write code, and no setting changes that.
2. **The provider's code**, if the model has it. If tools are hidden, the provider needs a search too, because its code can't look for them. Without one, for example because the server refused it, `codeMode` takes over.
3. **`codeMode`** for all others.
4. **A search without code**, if the user turned code mode off or the turn may not use it. That is the search of the provider or of the program. Without either, it's `toolSearch` with `toolCall`.
5. **All tools in the request**, if there are few or the user turned tool search off.

Tools are only hidden if it pays. [Anthropic recommends a search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool) from 10 tools or 10,000 tokens of definitions. So we hide the ones that aren't for almost every turn if there are more than 10 of them, or if they take more than 40,000 characters. The tools for files and the shell always stay in the request.

If a server refuses its own search or code, that step runs with all tools in the request. The next turn then goes to the next line in the list.

`toolCalling.strategy: "harness"` skips the providers' own ways, except for Codex. It's also the choice for people who don't want [Anthropic to keep the data of its code containers](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling) for up to 30 days.

## Which tools code may call

- `codeMode` may call every tool except those that only pass a call on, such as `mcpCall`. So a program can ask the user with `AskUserQuestion` and go on with the answer. It waits for that inside the call, and its time stands still. Scripts in OpenCode and Codex can ask the user too, and also wait inside the call.
- A provider's code may not call `bash`, `write` and `edit`: they may need the user's approval, [Anthropic's code gives up on a call after about 4 minutes](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling), and [OpenAI says to call such tools directly](https://developers.openai.com/api/docs/guides/tools-programmatic-tool-calling).
- OpenAI's programs may call `AskUserQuestion`. They stop until we send the answer, and the documentation names no limit for that. Try it with a real key. Anthropic's code gives up on it after those 4 minutes, so Claude asks directly there.
- `html_render` works everywhere. `html_preview` answers with a picture for the model. Our own code can return that. The providers don't say what their code does with a picture, so there the model calls it directly.
- Anthropic says to choose code or direct calls for each tool, and not both. We allow both, so that reading one file needs no container. Compare the two once we have turns with a real key.

## What each provider needs

**OpenAI.** [Tool search works best with namespaces](https://developers.openai.com/api/docs/guides/tools-tool-search): a hidden function on its own still shows its name and description. So hidden tools go into one namespace for each MCP server, and one for the others of ours. A function keeps its whole name in there, so a call means the same with and without a namespace. OpenRouter's search has no namespaces in its documentation, so there the tools stay flat.

**Anthropic.** Nothing new. `defer_loading` and `allowed_callers` can be on the same tool.

**Bedrock.** [Anthropic's search works there only with InvokeModel, and its code not at all](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool). We use Converse, so it's `codeMode`.

**Google.** [Its code execution](https://ai.google.dev/gemini-api/docs/code-execution) can't call our functions, so it's `codeMode`.

**Codex.** Seen with the real Codex 0.180.0 and a made-up model:

- Hidden tools need a namespace, or the thread doesn't start. The same goes for any name that begins with `mcp__`.
- With GPT-5.6 and GPT-6 the model only sees `exec` and `wait`. Its code finds hidden tools in `ALL_TOOLS` and calls them as `tools.<namespace>__<tool>(…)`. GPT-5.5 has a `tool_search` of Codex's own for them.
- We get such a call with `namespace` and `tool`. An answer has to be text: Codex refused text together with `structuredContent`.
- By default Codex tells the model after 30 seconds that its script is still running, and the model then asks again and again. While one of our tools asks the user, we count that with `thread/increment_elicitation` and `thread/decrement_elicitation`. With a script that waited for an answer, the model then asked once. Without it, it asked 7 times and gave up.
- A thread keeps the tools that it started with, so other tools mean a new thread.

**Claude Code.** Seen with the real 2.1.357 and a made-up server. [Its own Code Mode](https://code.claude.com/docs/en/code-mode) only works in a terminal, so it gets our `codeMode`:

- With the user's own sign-in it hides all MCP tools behind its own search, also `codeMode`. The model then sees the bare name. `_meta: {"anthropic/alwaysLoad": true}` in `tools/list` brings a tool back into the request.
- With an API key we start it with `--bare`, and it loads all tools.
- It cuts descriptions off after 4,096 characters. `CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH` raises that.

**Antigravity.** Seen with the real 1.6.3 and a made-up server: it lists all MCP tools as "Lazy", by name only, and the model has to open a file to see more. `_meta: {"antigravity/alwaysLoad": true}` puts a tool into the request, as `mcp_cowork_codeMode` and with its whole description.

So today's Rust version runs `codeMode` with neither of the two programs unless the model happens to look it up.

## What to build

With the providers. All four are done:

1. `inference.ToolPlan` makes the decision above for a turn. It says which tools go into the request, which of Cowork's helpers come with them, and what the provider has to be told.
2. `agent_program` marks the tools that have to be in the request for Claude Code and Antigravity, and Claude Code gets the longer limit for descriptions.
3. `codex_app_server` and `openai_responses` put hidden tools into namespaces: `cowork_mcp__<server>` for each MCP server, and `cowork` for our other tools. `inference.hidden_groups` makes them. With OpenAI the functions keep their full names, so that nothing else has to know about it.
4. `code_mode`, a pure package. `code_mode_tool` describes `codeMode` for a plan and never goes over the limit in `CodeModeSetup`. Core tools come first with their signatures, then MCP servers with how many tools they have, then the names of the rest. Give Claude Code the 24,000 characters that we ask it for. `ToolIndex` is the one search behind `tools.search` (`for_code`) and `toolSearch` (`of`). Keep it as long as the tools stay the same.

With the tools and the harness (steps 7c and 8):

5. The tools `codeMode`, `codeModeWait`, `toolSearch` and `toolCall`, as `HostTools`. Calls from code go through the same checks and approvals as direct ones. The time limit of a program stops while the user decides or answers. In Rust it runs on, so an answer after 30 seconds is too late. `js_vm` does this already, if the tools say in `CodeModeCatalog.waited_ns` how long they have waited. The rest is for the harness:
   - A question from a program belongs to the `codeMode` call in the chat.
   - `codeMode` doesn't answer that the program is still running while the user is asked something.
   - If the user dismisses a question, the turn stops as it does for a direct one. The program can't catch that.
   - A page from `html_render` shows in the chat as it does after a direct call.
   - If a program returns the result of a tool with a picture, the model gets the picture, as in Rust.
6. Up to 4 calls at once in `codeMode`, as in Rust. Blood's `js_vm` runs one at a time now.
7. One section in the system prompt for each case of the plan, and never two.
8. The settings and the capabilities in the app say what a model really gets.

## How we know it works

- Tests go through every provider with both settings on and off, with few and many tools, and with each refusal. They check that there is never more than one search, and that every tool can still be reached.
- The real Codex, Claude Code and Antigravity each run a turn against a made-up model that calls a hidden tool. Done with Codex 0.180.0, Claude Code 2.1.357 and Antigravity 1.6.3. `COWORK_LIVE_MANY=1` gives `live_turn` enough tools for that.
- With real keys: the same task with many tools, once for each row of the table, comparing tokens, time and result.
