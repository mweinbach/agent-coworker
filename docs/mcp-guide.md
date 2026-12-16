# Model Context Protocol (MCP) Guide

## Overview
The Model Context Protocol (MCP) provides a standardized way for agent-coworker to discover, communicate with, and utilize external tools and context providers. By integrating an MCP server, you can seamlessly extend the agent's capabilities—allowing it to access custom data sources, specialized APIs, or internal tools without modifying the core agent codebase. MCP acts as the bridge that dynamically exposes new tools and capabilities to the model at runtime.

## Configuration Layering
To provide maximum flexibility across different environments and projects, agent-coworker resolves MCP server configurations using a multi-layered approach. The configuration is merged in the following order (from highest to lowest precedence):

1. **Workspace (`.cowork/mcp-servers.json`)**: Project-specific configurations. This is ideal for tools that are only relevant to the current repository.
2. **User (`~/.cowork/config/mcp-servers.json`)**: Global configurations for the current user. Useful for developer-specific tools or personal access tokens that should be available across all projects.
3. **Built-in (`config/mcp-servers.json`)**: Default servers bundled with the agent-coworker installation.

Legacy `.agent/mcp-servers.json` files are not runtime fallback layers. Run `cowork migrate-agent-config` once to merge old workspace and user MCP configs into the canonical `.cowork` paths.

*Note: If the same server key is defined in multiple layers, the configuration from the higher-precedence layer will override the lower ones.*

### Workspace stdio trust gate

Because `.cowork/mcp-servers.json` is part of a repository, an untrusted (e.g. freshly cloned) workspace must not be able to launch local commands just by opening it or starting a turn. A **`stdio`** server defined in the **workspace** layer therefore does **not** auto-start unless the workspace is explicitly trusted. Trust is resolved only from non-workspace sources — it cannot be granted by the workspace's own config:

- set `"trustWorkspaceMcp": true` in `~/.cowork/config/config.json` (user-level), or
- set the `AGENT_TRUST_WORKSPACE_MCP=1` environment variable.

Until then, workspace servers using any transport, including servers bundled by workspace-scoped plugins, are skipped (with a `[MCP] Not auto-starting …` log line); user, built-in, and user-scoped plugin servers continue to load. Explicitly validating an untrusted workspace server (`cowork/mcp/server/validate`) does not launch it either: the server answers with a failed `mcp_server_validation` event ("Workspace MCP servers are untrusted (set trustWorkspaceMcp: true to enable).") without spawning its command or connecting.

## Server Configuration Schema
Workspace, user, and built-in `mcp-servers.json` files share one schema: a top-level `servers` array where each entry names the server and describes its transport and (optional) auth.

### Example Schema (`mcp-servers.json`)
```json
{
  "servers": [
    {
      "name": "my-stdio-server",
      "transport": {
        "type": "stdio",
        "command": "node",
        "args": ["/path/to/server.js"],
        "env": { "DEBUG": "1" }
      },
      "enabled": true,
      "auth": { "type": "none" }
    },
    {
      "name": "my-http-server",
      "transport": {
        "type": "http",
        "url": "https://api.example.com/mcp",
        "headers": { "x-tenant": "team-a" }
      },
      "auth": { "type": "api_key", "headerName": "authorization", "prefix": "Bearer " }
    }
  ]
}
```

- **`transport.type`**: `stdio` (local process; requires `command`, optional `args`/`env`/`cwd`) or `http`/`sse` (remote; requires `url`, optional `headers`).
- **`auth.type`**: `none`, `api_key` (optional `headerName`, `prefix`, `keyId`), or `oauth` (optional `scope`, `resource`, `oauthMode: "auto" | "code"`).
- **`enabled`**: Optional boolean. Omitted or `true` means the server is available to agent turns; `false` keeps the server configured and visible in management UIs but skips loading its tools.
- **`required`**, **`retries`**, **`icon`**: Optional operational metadata.

### Plugin-provided servers (`.mcp.json`)
Plugins bundle MCP servers with a different, Claude-compatible shape: a top-level `mcpServers` object keyed by server name. Plugin servers merge in after the workspace/user/system layers and are skipped on name collision, so custom servers always win. Custom servers configured directly in `mcp-servers.json` do not require a plugin or skill.

## Authentication Flows
For MCP servers that require secure access, agent-coworker supports standard authentication flows such as API Keys and OAuth.

- **API Key**: The user provides a static key which is passed to the server via headers or environment variables during initialization.
- **OAuth**: The agent facilitates the OAuth dance, redirecting the user to authenticate and then storing the resulting access/refresh tokens.

**Secure Storage:** 
Credentials are NEVER stored in the plain text configuration files. Once authenticated, credentials and tokens are securely saved in `.cowork/auth/mcp-credentials.json`. This file should be heavily restricted and is automatically added to the project's `.gitignore` to prevent accidental commits.

## Desktop UI & WebSocket Integration
All MCP management is built on top of the JSON-RPC WebSocket protocol, ensuring that the CLI, TUI, and Desktop UI remain thin clients.

Clients call JSON-RPC methods to manage MCP configurations (see `docs/websocket-protocol.md` for full request/response shapes):

- **`cowork/mcp/servers/read`**: Lists the effective merged server set plus per-layer config-file diagnostics.
- **`cowork/mcp/server/upsert`**: Adds or updates a server. Accepts `source: "workspace" | "user"` to pick the target layer, so both project-scoped and personal (all-projects) custom servers are supported.
- **`cowork/mcp/server/delete`**: Removes a server from the given editable layer.
- **`cowork/mcp/server/setEnabled`**: Toggles whether a configured server is loaded for future agent turns without deleting its configuration. Workspace and user servers update their owning `mcp-servers.json`; plugin servers update plugin override state; built-in system servers are read-only.
- **`cowork/mcp/server/validate`**: Tests the connection to an MCP server. The server attempts to initialize the transport and perform a handshake, returning a success or failure event to the UI.
- **`cowork/mcp/server/auth/authorize`**, **`cowork/mcp/server/auth/callback`**, **`cowork/mcp/server/auth/setApiKey`**: Drive the OAuth and API-key credential flows.

This WebSocket-first approach ensures that any UI client can configure and validate MCP servers using the exact same underlying logic.

## Deferred tool search and live connections

MCP-enabled turns expose two stable harness tools instead of every server's full schema:

- `toolSearch({ query, limit?, offset? })` searches the current catalog by name or capability. It returns names, descriptions, and input schemas for up to five matches by default (maximum 20). Use `nextOffset` to page through results, or `query: "*"` to browse.
- `mcpCall({ name, arguments })` invokes an exact `mcp__{serverName}__{toolName}` name with arguments matching its discovered schema. Names learned earlier in a conversation remain usable while the tool is available.

These tools stay present even when no servers are connected. Each search and call re-reads the effective server configuration and credentials, so existing sessions, including turns already running, can use servers added, enabled, or authenticated afterward. Workspace changes apply to that workspace; user-level changes apply to each workspace subject to its effective layering and trust settings. Disabled or removed tools are no longer callable, and calls to replaced servers use the current connection. If a tool's schema changes, search again before retrying with new arguments.

The workspace catalog owns transport connections separately from model turns. Unchanged servers reuse their connections when another server changes. Replaced connections remain alive only until outstanding tool calls finish, then close. Closing the final session releases that workspace's connections. Transient connection failures are retried after a 30-second backoff; changing a server's configuration or credentials causes an immediate reload.

Discovery and execution both apply workspace trust, per-server enablement, role filtering, and profile `allowedMcpServers` restrictions. Calls use the original MCP tool ID for the mutation gate and preserve MCP content, metadata, and errors. The same search/call interface works across provider runtimes, including Codex app-server dynamic tools, without changing schemas during an in-progress provider turn.

MCP configuration, validation, and authentication can run while a model turn is active. They use a separate MCP operation lock and do not alter provider-connection state. The session-level `enableMcp` setting still changes between turns; a turn started with MCP disabled does not gain the search/call interface mid-turn.

Gemini native MCP servers (`providerOptions.google.nativeMcpServer` / `nativeMcpServers`, read only from the user config file or built-in defaults) are remote endpoints that Google calls on the model's behalf, outside Cowork's MCP client and its approvals. A turn therefore declares them to Gemini only as far as that session's MCP permissions allow, by the same rule as Cowork's MCP tools: none when the session has `enableMcp` off or runs as a read-only role (explorer, research, reviewer) without a profile, and under a profile's `allowedMcpServers` only the servers whose `name` is listed. A server with no `name` cannot match an allowlist, so it is declared only to sessions without one.

## Protocol support

Cowork's client (`crates/cowork-mcp/src/client.rs`, wire rules in `protocol.rs`) speaks both MCP eras and picks per server:

- **Era detection.** stdio and Streamable HTTP servers are probed with `server/discover` (2026-07-28). A `DiscoverResult` or a recognized modern error (`-32020`/`-32021`/`-32022`) means the server is modern; anything else falls back to the legacy `initialize` handshake (2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05). A stdio server that has not answered the probe within 1.5s gets `initialize` alongside it, so servers that ignore unknown requests still connect quickly. The deprecated HTTP+SSE transport is always legacy.
- **Modern servers (2026-07-28)** get the per-request `_meta` (`io.modelcontextprotocol/protocolVersion`, `clientCapabilities`, `clientInfo`); on HTTP the `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name` and `x-mcp-header` → `Mcp-Param-*` headers (Base64-sentinel encoded where needed; tools with invalid `x-mcp-header` annotations are left out with a warning); `input_required` retries for `tools/call`, `prompts/get` and `resources/read`; and a `subscriptions/listen` stream that refreshes the tool catalog on `notifications/tools/list_changed`.
- **Legacy servers** get an `initialize` that declares `roots` and `elicitation` (form and URL), the Streamable HTTP GET stream for server-initiated messages (resumed with `Last-Event-ID`; if it cannot be reopened after six attempts in a row the connection is replaced, so a changed tool list is not missed), and re-initialization when a session expires (HTTP 404).
- **Tasks.** Long-running calls can run as tasks in either generation: the tasks extension (`io.modelcontextprotocol/tasks`, `resultType: "task"`, `tasks/get` / `tasks/update` / `tasks/cancel`) on modern servers, and task-augmented `tools/call` (`tasks/get` / `tasks/result`) on 2025-11-25 servers whose tools allow it (`execution.taskSupport`). Cowork polls at the server's interval (or sooner on a pushed status notification), answers a task's input requests, and follows a task for up to two hours. Tasks in flight are recorded (by a hash of the conversation, server, tool and arguments, never the arguments themselves) in `~/.cowork/state/mcp-tasks.json`; if Cowork restarts or crashes mid-task, the same conversation repeating the same call follows the task already running instead of starting the work again. "Server" here is the server's name and transport (command, arguments, environment, URL and configured headers) but not the stored credential, so a refreshed OAuth token or a replaced API key still resumes the task, while a renamed or repointed server does not. Another conversation making an identical call starts its own task, and so does a second identical call while the first is still being followed. If the server cannot be asked about a recorded task (it is unreachable or answers with an error other than not knowing the task), the call fails and the record is kept, so repeating the call resumes the task rather than running the work twice. Records end when the task does, when the user stops it, when the server reports the task unknown, or at the task's TTL (24 hours at most). Records written by earlier versions (not tied to a conversation) are never resumed and expire with their TTL.
- **Server requests and input.** `roots/list` returns the workspace and the session's read roots. Elicitations reach the session's user as structured questions; URL-mode elicitations show the full URL and domain and open it only on consent. Background sessions without a user cancel them. Sampling (`sampling/createMessage`) runs on the session's current model with every tool disabled, provider-native ones included (Gemini File Search, Maps, native MCP servers, web search), after the user approves each request in a prompt that shows the server, its system prompt and the conversation (at most 16,384 output tokens); sessions without a user reject it. Sessions on the Codex, Claude Code and Antigravity runtimes do not offer sampling, because those runtimes take no output-token limit from Cowork and could not keep a request under the approved one. A connection is shared by the workspace's conversations, so a server request always goes to the conversation whose call it belongs to: modern servers ask in their results, and legacy Streamable HTTP sends a call's requests on that call's own response stream. Legacy stdio and HTTP+SSE servers send requests that name no call, so on those connections calls of different conversations run one at a time; a request that arrives where its call cannot be told apart (the legacy HTTP GET stream while several conversations' calls are in flight) is answered for no one.
- **Progress and cancellation.** Every call carries a `progressToken`; progress notifications keep a call alive past the 60-second inactivity timeout, up to 30 minutes. Abandoning a call (Stop, timeout) sends `notifications/cancelled` (stdio, legacy HTTP), or `tasks/cancel` for a task.
- **Results.** `CallToolResult` content reaches the model natively: images as media for models that read them, text, resource links and embedded resources as text, and `structuredContent` as JSON when there is no media. Next to media, `structuredContent` is added as a compact JSON text part unless a text block already holds the same value; that text is bounded by the tool-output overflow threshold like any other result, while the media itself is never spilled.
- **Server icons.** Icons a server reports in its `serverInfo` (`https:` or `data:` sources) are resolved by the server into `data:` URIs (fetched once through the SSRF-safe fetcher, image types only, 128 KiB at most) and sent as `serverIcons` on `mcp_servers` entries and `mcp_server_validation` events; the desktop shows them when no `icon` is configured, picking the one made for the current light or dark theme.
- **Skills over MCP** (`io.modelcontextprotocol/skills`, SEP-2640). A server that declares the extension exposes `mcp__{server}__mcp_skills_list`, `mcp__{server}__mcp_skill_load` and `mcp__{server}__mcp_skill_read_file`. Loading a skill asks the user first; the approval covers only that conversation and binds to the skill's complete manifest (every file URI and SHA-256 digest), so a changed file asks again. `SKILL.md` and every supporting file are verified against the manifest (byte size, digest, and frontmatter field by field) before use, file reads are confined to that manifest, nothing is read before approval, and loaded instructions are tagged with their server and never grant the tool permissions (`allowed-tools`) they ask for. Skills with `"resources": "dynamic"`, or that exceed 512 files or 16 MiB, are declined, and background sessions without a user cannot load them. The skill tools are the only way to a skill's files: on such a server `mcp_resources_read` refuses any `skill://` URI, any file named `SKILL.md`, and anything inside a skill the server lists (or that a skill tool looked up), comparing URIs case-insensitively and after percent-decoding, dropping query and fragment, and resolving `.`/`..` segments, even in a conversation that already approved the skill. The server's skill list is read once per connection for this check, and a read is refused when that list cannot be read. Servers that do not declare the extension are unaffected.
- **Resources and prompts.** A server that declares `resources` also exposes `mcp__{server}__mcp_resources_list`, `mcp__{server}__mcp_resource_templates_list` and `mcp__{server}__mcp_resources_read`; one that declares `prompts` exposes `mcp__{server}__mcp_prompts_list` and `mcp__{server}__mcp_prompts_get`. A real tool of the same name takes precedence. A server that does not declare `tools` is not asked for its tool list.

## Troubleshooting
If an MCP tool isn't showing up or is failing validation, follow these steps to diagnose the issue:

1. **Check Configuration Syntax**: Ensure your `mcp-servers.json` is valid JSON. A trailing comma or missing quote will prevent the file from parsing.
2. **Validate the Transport**:
   - For `stdio`: Verify that the `command` is available in your system's PATH and that the `args` point to the correct file. Run the command manually in your terminal to see if the process starts or crashes immediately.
   - For `http`: Ensure the URL is reachable from your machine and that no firewalls or proxies are blocking the request.
3. **Inspect WebSocket Logs**: Run the agent server in debug mode or check the local observability stack (Vector/Victoria). Look for the response to the `mcp_server_validate` event. The server will emit detailed error messages if the handshake fails.
4. **Verify Authentication**: If the server requires authentication, check `.cowork/auth/mcp-credentials.json` to ensure valid tokens exist for that server. If an API key expired, you may need to re-authenticate or clear the entry from the credentials file to force a new prompt.
5. **Check Layer Overrides**: If your changes aren't taking effect, verify that a higher-precedence configuration file isn't overriding your target configuration.
