use std::path::{Path, PathBuf};

use cowork_config::{
    get_ai_coworker_paths, host_platform, is_inside, path_has_link_component, resolve_home_dir,
    user_memory_db_path,
};
use cowork_mcp::PluginScope;
use cowork_protocol::JsonRpcLiteClientMessage;
use cowork_tools::SkillScope;
use cowork_tools::memory::CHATS_FOLDER;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::jsonrpc::ConnectionRpcState;
use crate::mobile_h3::pairing_store::H3TrustedDeviceRecord;
use crate::registry::{ConnectionAccessFlags, ServerRuntimeState};
use crate::startup::MobileDevicePermissions;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobilePermissionKey {
    Turns,
    ServerRequests,
    ProviderAuth,
    McpAuth,
    WorkspaceSettings,
    Backups,
    Conversations,
}

impl MobilePermissionKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turns => "turns",
            Self::ServerRequests => "serverRequests",
            Self::ProviderAuth => "providerAuth",
            Self::McpAuth => "mcpAuth",
            Self::WorkspaceSettings => "workspaceSettings",
            Self::Backups => "backups",
            Self::Conversations => "conversations",
        }
    }

    pub fn is_granted_on(self, perms: &MobileDevicePermissions) -> bool {
        match self {
            Self::Turns => perms.turns,
            Self::ServerRequests => perms.server_requests,
            Self::ProviderAuth => perms.provider_auth,
            Self::McpAuth => perms.mcp_auth,
            Self::WorkspaceSettings => perms.workspace_settings,
            Self::Backups => perms.backups,
            Self::Conversations => perms.conversations,
        }
    }
}

const ALWAYS_ALLOWED_H3_RPC_METHODS: &[&str] = &[
    "initialize",
    "initialized",
    "thread/unsubscribe",
    "workspace/list",
    "workspace/switch",
    "cowork/provider/catalog/read",
    "cowork/provider/authMethods/read",
    "cowork/provider/status/refresh",
    "cowork/provider/capabilities/check",
    "cowork/provider/codexAppServer/status",
    "cowork/provider/runtime/status",
    "cowork/runtime/libreoffice/check",
    "cowork/agentProfiles/catalog/read",
    "cowork/skills/catalog/read",
    "cowork/skills/list",
    "cowork/skills/read",
    "cowork/skills/installation/read",
    "cowork/plugins/catalog/read",
    "cowork/plugins/read",
];

const TASK_READ_METHODS: &[&str] = &[
    "task/list",
    "task/read",
    "task/artifact/version/compare",
    "task/artifact/version/preview",
];

/// `cowork/session/config/set` and `cowork/session/defaults/apply` `config` keys that
/// `persist_project_config_patch` routes to the user-global `~/.cowork/config/config.json` rather
/// than the workspace config.
const USER_GLOBAL_SESSION_CONFIG_KEYS: &[&str] = &[
    "observabilityEnabled",
    "advancedMemory",
    "memoryGenerationModel",
    "clearMemoryGenerationModel",
    "skillImprovementEnabled",
    "skillImprovementModel",
    "clearSkillImprovementModel",
    "skillImprovementScope",
    "skillImprovementExcludedSkills",
];

const GLOBAL_MEMORY_FOLDER: &str = "_global";
const SKILL_CHECK_UPDATE_DESTINATIONS: &[&str] = &[".cowork/skills", ".agents/skills"];

/// Use the desktop HTTP validation rules while preserving the mobile endpoint's
/// established diagnostic strings for malformed messages.
pub fn parse_http_jsonrpc_payload(raw: &Value) -> Result<JsonRpcLiteClientMessage, &'static str> {
    crate::transport::parse_http_jsonrpc_payload(raw).map_err(|_| {
        let Some(obj) = raw.as_object() else {
            return "JSON-RPC payload must be an object.";
        };
        if let Some(id) = obj.get("id")
            && !id.is_string()
            && !id.is_number()
        {
            return if obj.contains_key("method") {
                "JSON-RPC id must be a string or number."
            } else {
                "JSON-RPC response id must be a string or number."
            };
        }
        if !obj.contains_key("result")
            && !obj.contains_key("error")
            && obj
                .get("method")
                .and_then(Value::as_str)
                .is_none_or(|m| m.trim().is_empty())
        {
            return "JSON-RPC method is required.";
        }
        "Invalid JSON-RPC-lite envelope"
    })
}

pub fn get_required_h3_permissions(message: &JsonRpcLiteClientMessage) -> Vec<MobilePermissionKey> {
    let (method, params) = match message {
        JsonRpcLiteClientMessage::ClientResponse(_) => {
            return vec![MobilePermissionKey::ServerRequests];
        }
        JsonRpcLiteClientMessage::Request(r) => (r.method.as_str(), r.params.as_ref()),
        JsonRpcLiteClientMessage::Notification(n) => (n.method.as_str(), n.params.as_ref()),
    };

    // The LibreOffice probe is always allowed, but its `smoke` conversion launches a headless
    // `soffice` render, so it needs `turns` like any other command execution. Anything but an
    // omitted, `null` or `false` flag fails closed.
    if method == "cowork/runtime/libreoffice/check"
        && params
            .and_then(|p| p.get("smoke"))
            .is_some_and(|smoke| !smoke.is_null() && smoke != &Value::Bool(false))
    {
        return vec![MobilePermissionKey::Turns];
    }

    if ALWAYS_ALLOWED_H3_RPC_METHODS.contains(&method) {
        return Vec::new();
    }

    // Persisted session state. Reading a thread's harness context exposes conversation state;
    // deleting a session (which also stops its running turn), renaming it, replacing its harness
    // context, changing its model or usage budget, or uploading a file changes persisted thread or
    // workspace state, like `thread/pinned/set`. None of these may fall through to the
    // `workspaceSettings` default.
    if method == "cowork/session/harnessContext/get" {
        return vec![MobilePermissionKey::Conversations];
    }
    if matches!(
        method,
        "cowork/session/delete"
            | "cowork/session/title/set"
            | "cowork/session/harnessContext/set"
            | "cowork/session/model/set"
            | "cowork/session/usageBudget/set"
            | "cowork/session/file/upload"
    ) {
        return vec![
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }
    // `cowork/session/config/set` mutates a thread's persisted config overrides (and can re-render
    // a child thread's prompt) and persists root-session defaults to workspace config, so it needs
    // both `workspaceSettings` and `conversations`.
    if method == "cowork/session/config/set" {
        return vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Conversations,
        ];
    }
    // `cowork/session/defaults/apply` persists workspace defaults; when a non-null `threadId` is
    // supplied it also inspects and mutates that thread, so require `conversations` too.
    if method == "cowork/session/defaults/apply" {
        if params
            .and_then(|p| p.get("threadId"))
            .is_some_and(|id| !id.is_null())
        {
            return vec![
                MobilePermissionKey::WorkspaceSettings,
                MobilePermissionKey::Conversations,
            ];
        }
        return vec![MobilePermissionKey::WorkspaceSettings];
    }

    // Routes that spawn a local process or run a model job: starting the local LM Studio server,
    // replacing the managed Codex app-server binary, listing/refreshing OpenAI native connectors
    // (which spawns the Codex app-server), rendering presentation previews (which spawns headless
    // `soffice`), generating memories from a thread's conversation, and running or restoring
    // skill-improvement jobs. They keep the `workspaceSettings` grant and also need `turns`; memory
    // generation reads the source thread's conversation, so it needs `conversations` too.
    if matches!(
        method,
        "cowork/memory/advanced/generate" | "cowork/memory/advanced/folder/generate"
    ) {
        return vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }
    if matches!(
        method,
        "cowork/provider/lmstudio/local/start"
            | "cowork/provider/codexAppServer/update"
            | "cowork/provider/runtime/update"
            | "cowork/skills/improvement/run"
            | "cowork/skills/improvement/restore"
            | "cowork/connectors/openai-native/list"
            | "cowork/connectors/openai-native/refresh"
            | "cowork/workspace/presentation/preview"
    ) {
        return vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Turns,
        ];
    }

    // External conversation import. Discovery, preview and mapping validation read external
    // transcripts and probe host paths; the import itself persists root threads and can register
    // host directories as workspaces, so `get_h3_request_denial` also refuses it outright.
    if method.starts_with("cowork/conversationImport/") {
        return match method {
            "cowork/conversationImport/sources/list"
            | "cowork/conversationImport/preview"
            | "cowork/conversationImport/workspaceMappings/validate" => vec![
                MobilePermissionKey::WorkspaceSettings,
                MobilePermissionKey::Conversations,
            ],
            _ => vec![
                MobilePermissionKey::WorkspaceSettings,
                MobilePermissionKey::Conversations,
                MobilePermissionKey::Turns,
            ],
        };
    }

    if matches!(
        method,
        "thread/fork"
            | "thread/pinned/set"
            | "thread/archived/set"
            | "thread/project/set"
            | "thread/unread/set"
            | "thread/section/set"
            | "thread/section/upsert"
            | "thread/section/delete"
            | "command/execute"
    ) {
        return vec![
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }

    if method == "thread/start" || method.starts_with("turn/") {
        return vec![MobilePermissionKey::Turns];
    }

    // Sub-agents run model turns with workspace tools (`spawn`, `input/send`, `resume`) or stop
    // them (`close`), so they need the same grants as starting/forking a turn; reading a child's
    // conversation (`list`, `inspect`, `wait`) needs `conversations`. None of them may fall
    // through to the `workspaceSettings` default, which would bypass a denied Turns grant.
    if matches!(
        method,
        "cowork/session/agent/spawn"
            | "cowork/session/agent/input/send"
            | "cowork/session/agent/resume"
            | "cowork/session/agent/close"
    ) {
        return vec![
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }
    if matches!(
        method,
        "cowork/session/agent/list" | "cowork/session/agent/inspect" | "cowork/session/agent/wait"
    ) {
        return vec![MobilePermissionKey::Conversations];
    }
    if method.starts_with("cowork/session/agent/") {
        // Unknown future agent methods fail closed to the strictest grant set.
        return vec![
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }

    if method == "cowork/session/state/read" {
        return vec![MobilePermissionKey::WorkspaceSettings];
    }

    if method == "cowork/workspace/bootstrap" {
        return vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Conversations,
        ];
    }

    if matches!(
        method,
        "thread/list" | "thread/read" | "thread/hydrate" | "thread/resume" | "command/list"
    ) {
        return vec![MobilePermissionKey::Conversations];
    }

    if method.starts_with("task/") {
        if TASK_READ_METHODS.contains(&method) {
            return vec![MobilePermissionKey::Conversations];
        }
        return vec![
            MobilePermissionKey::Conversations,
            MobilePermissionKey::Turns,
        ];
    }

    if method.starts_with("cowork/provider/auth/") {
        return vec![MobilePermissionKey::ProviderAuth];
    }

    if method.starts_with("cowork/mcp/") {
        return required_h3_mcp_permissions(method);
    }

    if method.starts_with("cowork/memory/")
        || method == "cowork/plugins/install/preview"
        || method == "cowork/skills/install/preview"
        || method.starts_with("cowork/workspace/document/")
        || method.starts_with("cowork/workspace/spreadsheet/")
        || method.starts_with("cowork/workspace/office/")
    {
        return vec![MobilePermissionKey::WorkspaceSettings];
    }

    if method.starts_with("cowork/backups/") {
        return vec![MobilePermissionKey::Backups];
    }

    vec![MobilePermissionKey::WorkspaceSettings]
}

/// Grants for the `cowork/mcp/*` surface. This is deliberately stricter than TS
/// (`src/server/transport/h3/permissions.ts`), which only required `workspaceSettings` (plus
/// `mcpAuth` for auth) for every MCP method.
///
/// Any method that can connect to a configured server can start its stdio command, i.e. spawn an
/// arbitrary local subprocess with no approval or sandbox, so it also needs `turns`, the grant
/// that already lets a device run workspace commands through model turns. `workspaceSettings`
/// alone only lets a device read and edit MCP config; it must not execute that config.
fn required_h3_mcp_permissions(method: &str) -> Vec<MobilePermissionKey> {
    match method {
        // Config reads and edits. Edits are additionally restricted to workspace-scoped targets by
        // `get_h3_request_denial`, and a newly written workspace server only auto-starts when the
        // desktop user has set `trustWorkspaceMcp`.
        "cowork/mcp/list"
        | "cowork/mcp/servers/read"
        | "cowork/mcp/server/upsert"
        | "cowork/mcp/server/delete"
        | "cowork/mcp/server/setEnabled" => vec![MobilePermissionKey::WorkspaceSettings],
        // Connects to the server, which spawns a stdio server's configured command.
        "cowork/mcp/server/validate" => vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Turns,
        ],
        // Starts an OAuth challenge against the server's HTTP endpoint; never spawns a command.
        "cowork/mcp/server/auth/authorize" => vec![MobilePermissionKey::McpAuth],
        // TS validates the server after a successful credential save (`McpManager.setApiKey` /
        // `callback`), which can execute its stdio command. The Rust handlers currently only save
        // the credential, but gate them as if they validate so restoring that parity cannot
        // reopen an execution path for a device without `turns`.
        "cowork/mcp/server/auth/setApiKey" | "cowork/mcp/server/auth/callback" => vec![
            MobilePermissionKey::McpAuth,
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Turns,
        ],
        // Unknown future MCP methods fail closed to the strictest grant set.
        _ if method.starts_with("cowork/mcp/server/auth/") => vec![
            MobilePermissionKey::McpAuth,
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Turns,
        ],
        _ => vec![
            MobilePermissionKey::WorkspaceSettings,
            MobilePermissionKey::Turns,
        ],
    }
}

/// A request the H3 transport refuses whatever grants the device holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H3RequestDenial {
    /// The request would change the global user MCP layer (`~/.cowork/config/mcp-servers.json`
    /// or user-scoped plugin MCP overrides).
    UserMcpConfigMutation,
    /// The request would install, update, enable, disable or delete a user-scoped plugin. User
    /// plugins can bundle MCP servers, which join the user MCP layer.
    UserPluginConfigMutation,
    /// The request would add a skill to the user (`global`) layer, which every workspace's turns
    /// load as instructions.
    UserSkillConfigMutation,
    /// The request would create, change, copy into or delete a user (`global`) agent profile,
    /// which every workspace's sub-agents can use.
    UserAgentProfileConfigMutation,
    /// The request would write or delete user-scoped memory, which every workspace's turns load.
    UserMemoryMutation,
    /// The request would change user-global config (`~/.cowork/config/config.json`, custom models,
    /// model preferences, or global Codex connector settings), which applies across every
    /// workspace.
    UserConfigMutation,
    /// The request would add or remove a marketplace in the global user registry
    /// (`~/.cowork/config/marketplaces.json`).
    UserMarketplaceConfigMutation,
    /// The request would preview, install or import a skill or plugin from a local host path.
    LocalExtensionSourceDesktopOnly,
    /// `cowork/conversationImport/import` persists root threads and can register host directories
    /// as workspaces.
    ConversationImportDesktopOnly,
}

impl H3RequestDenial {
    /// Stable machine-readable reason, returned as `error.data.reason`.
    pub fn reason(self) -> &'static str {
        match self {
            Self::UserMcpConfigMutation => "userMcpConfigReadOnly",
            Self::UserPluginConfigMutation => "userPluginConfigReadOnly",
            Self::UserSkillConfigMutation => "userSkillConfigReadOnly",
            Self::UserAgentProfileConfigMutation => "userAgentProfileConfigReadOnly",
            Self::UserMemoryMutation => "userMemoryReadOnly",
            Self::UserConfigMutation => "userConfigReadOnly",
            Self::UserMarketplaceConfigMutation => "userMarketplaceConfigReadOnly",
            Self::LocalExtensionSourceDesktopOnly => "localExtensionSourceDesktopOnly",
            Self::ConversationImportDesktopOnly => "conversationImportDesktopOnly",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::UserMcpConfigMutation => {
                "Paired mobile devices can only change workspace MCP servers. Edit user (global) \
                 MCP servers in Cowork Desktop."
            }
            Self::UserPluginConfigMutation => {
                "Paired mobile devices can only change workspace plugins. Install or change user \
                 (global) plugins in Cowork Desktop."
            }
            Self::UserSkillConfigMutation => {
                "Paired mobile devices can only add workspace skills. Install or copy user \
                 (global) skills in Cowork Desktop."
            }
            Self::UserAgentProfileConfigMutation => {
                "Paired mobile devices can only change workspace agent profiles. Change user \
                 (global) agent profiles in Cowork Desktop."
            }
            Self::UserMemoryMutation => {
                "Paired mobile devices can only change workspace memory. Edit user memory in \
                 Cowork Desktop."
            }
            Self::UserConfigMutation => {
                "Paired mobile devices can only change workspace and session settings. Edit user \
                 (global) settings in Cowork Desktop."
            }
            Self::UserMarketplaceConfigMutation => {
                "Paired mobile devices cannot add or remove marketplaces. Manage user (global) \
                 marketplaces in Cowork Desktop."
            }
            Self::LocalExtensionSourceDesktopOnly => {
                "Paired mobile devices cannot preview, install or import skills or plugins from \
                 local paths. Use a remote source or install them in Cowork Desktop."
            }
            Self::ConversationImportDesktopOnly => {
                "Importing conversations can add workspaces, so it is only available in Cowork \
                 Desktop."
            }
        }
    }
}

/// Refusals that depend on request params rather than on the method alone. They are checked after
/// `get_required_h3_permissions`, so a missing grant is still reported as such first.
///
/// A device's trust is scoped to a workspace, but user-layer MCP servers, including those bundled
/// by user-scoped plugins, start for every workspace and are exempt from the `trustWorkspaceMcp`
/// gate (they auto-start on the next turn and validate without the trust check). Writing one is
/// therefore a deferred, global command execution primitive, so no grant combination lets a
/// paired device change the user MCP or plugin layer; that stays a desktop-only action. Workspace
/// MCP servers and workspace plugins stay editable because their MCP servers only start once the
/// desktop user sets `trustWorkspaceMcp`. Skills cannot declare MCP servers, but a user-scoped
/// (`global`) skill is loaded as instructions into every workspace's turns, so a device trusted
/// for one workspace could steer the agent in all of them. Adding skills to the user layer
/// (install, copy, import) is therefore desktop-only too; workspace skills stay installable.
/// Enabling, disabling or deleting an already-installed skill is not refused; updating or checking
/// updates for an installation is restricted to workspace-scoped skills (matching plugins). User (`global`) agent profiles and user-scoped memory
/// likewise reach every workspace (sub-agent instructions and memory loaded into every turn), so
/// creating, copying into, changing or deleting them is desktop-only; workspace profiles and
/// workspace memory stay editable. User-global config keys in `cowork/session/config/set` and
/// `cowork/session/defaults/apply` (`~/.cowork/config/config.json`), user-global custom model and
/// model-preference mutations, `cowork/connectors/openai-native/setEnabled` (which mutates global
/// Codex connector config and spawns Codex), and marketplace registry mutations
/// (`~/.cowork/config/marketplaces.json`) also apply globally, so they stay desktop-only too.
/// Previewing, installing, or importing skills or plugins from local host paths is refused so a
/// paired device cannot probe or copy arbitrary host directories. A conversation import can
/// register arbitrary host directories as workspaces (and persist threads that can then run turns
/// there), so it is desktop-only too. TS had none of these checks.
pub fn get_h3_request_denial(
    message: &JsonRpcLiteClientMessage,
    workspace_targets_allowed: impl FnOnce(Option<&str>, &[&str]) -> bool,
) -> Option<H3RequestDenial> {
    let (method, params) = match message {
        JsonRpcLiteClientMessage::ClientResponse(_) => return None,
        JsonRpcLiteClientMessage::Request(r) => (r.method.as_str(), r.params.as_ref()),
        JsonRpcLiteClientMessage::Notification(n) => (n.method.as_str(), n.params.as_ref()),
    };
    let param = |key: &str| params.and_then(|p| p.get(key)).filter(|v| !v.is_null());
    let is_workspace = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .is_some_and(|s| s.trim() == "workspace")
    };

    // Plugin installs require `targetScope`; update/checkUpdate/enable/disable/delete take an
    // optional `scope` and, when it is omitted, act on the first installed plugin with that id in
    // any scope, which may be a user plugin. Only an explicit workspace scope is accepted.
    let cwd = param("cwd").and_then(Value::as_str);
    let plugin_mutation: Option<(&str, &[&str])> = match method {
        "cowork/plugins/install" | "cowork/import/plugin" => {
            Some(("targetScope", &[".cowork/plugins"]))
        }
        "cowork/plugins/update" | "cowork/plugins/checkUpdate" => {
            Some(("scope", &[".cowork/plugins"]))
        }
        "cowork/plugins/enable" | "cowork/plugins/disable" => {
            Some(("scope", &[".cowork/plugins.json"]))
        }
        // Deletion can remove an installation from either discovery root and edit its override.
        "cowork/plugins/delete" => Some((
            "scope",
            &[".cowork/plugins", ".agents/plugins", ".cowork/plugins.json"],
        )),
        _ => None,
    };
    if let Some((key, destinations)) = plugin_mutation {
        if !is_workspace(param(key)) || !workspace_targets_allowed(cwd, destinations) {
            return Some(H3RequestDenial::UserPluginConfigMutation);
        }
        return local_extension_source_denial(method, params);
    }

    // `cowork/skills/*` scopes are `project` | `global`; `cowork/import/skill` uses
    // `workspace` | `user`. Anything but the workspace value (including a missing one) is refused.
    let skill_workspace_scope = match method {
        "cowork/skills/install" | "cowork/skills/installation/copy" => Some("project"),
        "cowork/import/skill" => Some("workspace"),
        _ => None,
    };
    if let Some(workspace_value) = skill_workspace_scope {
        let is_workspace_skill_scope = param("targetScope")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim() == workspace_value);
        if !is_workspace_skill_scope || !workspace_targets_allowed(cwd, &[".cowork/skills"]) {
            return Some(H3RequestDenial::UserSkillConfigMutation);
        }
        return local_extension_source_denial(method, params);
    }

    // `cowork/skills/installation/checkUpdate` and `cowork/skills/installation/update` accept only
    // `cwd` and `installationId` (no `scope`). Reject missing/non-workspace ids and disallowed
    // workspace skill roots here; `get_h3_local_source_denial` resolves the installation against
    // `runtime` to confirm it is project/workspace-scoped.
    if is_skill_installation_update_method(method) {
        let installation_id = param("installationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let non_workspace_id = installation_id
            .is_some_and(|id| id.starts_with("built-in:") || id.starts_with("plugin:user:"));
        return (installation_id.is_none()
            || non_workspace_id
            || !workspace_targets_allowed(cwd, SKILL_CHECK_UPDATE_DESTINATIONS))
        .then_some(H3RequestDenial::UserSkillConfigMutation);
    }

    if let Some(denial) = local_extension_source_denial(method, params) {
        return Some(denial);
    }

    if method == "cowork/conversationImport/import" {
        return Some(H3RequestDenial::ConversationImportDesktopOnly);
    }

    if matches!(
        method,
        "cowork/marketplaces/add" | "cowork/marketplaces/remove"
    ) {
        return Some(H3RequestDenial::UserMarketplaceConfigMutation);
    }

    if matches!(
        method,
        "cowork/connectors/openai-native/setEnabled"
            | "cowork/provider/customModel/add"
            | "cowork/provider/customModel/delete"
            | "cowork/provider/model/setEnabled"
            | "cowork/provider/model/resetEnabled"
            | "cowork/provider/model/setCompaction"
    ) {
        return Some(H3RequestDenial::UserConfigMutation);
    }

    if matches!(
        method,
        "cowork/session/config/set" | "cowork/session/defaults/apply"
    ) {
        let mutates_user_config =
            param("config")
                .and_then(Value::as_object)
                .is_some_and(|config| {
                    USER_GLOBAL_SESSION_CONFIG_KEYS
                        .iter()
                        .any(|key| config.contains_key(*key))
                });
        return mutates_user_config.then_some(H3RequestDenial::UserConfigMutation);
    }

    // Agent profile scopes are `workspace` | `global`. `workspaceAvailability/set` only toggles a
    // global profile for this workspace, but it writes the workspace overrides file, so its
    // destination is still checked. Unknown future profile mutations fail closed.
    if method.starts_with("cowork/agentProfiles/") && method != "cowork/agentProfiles/catalog/read"
    {
        let scope_ok = match method {
            "cowork/agentProfiles/upsert" => {
                is_workspace(param("profile").and_then(|profile| profile.get("scope")))
            }
            "cowork/agentProfiles/delete" => is_workspace(param("scope")),
            "cowork/agentProfiles/copy" => {
                is_workspace(param("copy").and_then(|copy| copy.get("targetScope")))
            }
            "cowork/agentProfiles/workspaceAvailability/set" => true,
            _ => false,
        };
        return (!scope_ok || !workspace_targets_allowed(cwd, &[".cowork/agent-profiles"]))
            .then_some(H3RequestDenial::UserAgentProfileConfigMutation);
    }

    // Memory scopes are `workspace` | `user`; the handler treats anything but `user` as the
    // workspace, but only an explicit workspace scope is accepted here. A workspace's memory
    // database is `<cwd>/.cowork/memory.sqlite`, which is the user database when `cwd` is home.
    if matches!(method, "cowork/memory/upsert" | "cowork/memory/delete") {
        return (!is_workspace(param("scope"))
            || !workspace_targets_allowed(cwd, &[".cowork/memory.sqlite"]))
        .then_some(H3RequestDenial::UserMemoryMutation);
    }

    // Advanced memory entries live under `<cowork_home>/memories/<folder>` rather than under
    // `<cwd>/.cowork/memory.sqlite`. Non-folder mutations take no `scope` and target `cwd`'s own
    // folder; explicit `folder/{list,upsert,delete,generate}` calls can name `_global`, `(chats)`,
    // or another workspace's folder. Verify `cwd` is an authorized workspace and immediately
    // reject omitted or shared folders here; `get_h3_local_source_denial` checks the exact
    // `workspace_folder_key()` against `runtime` (and rejects `cwd` values that resolve to a
    // shared folder such as `(chats)`).
    if matches!(
        method,
        "cowork/memory/advanced/upsert"
            | "cowork/memory/advanced/delete"
            | "cowork/memory/advanced/generate"
    ) {
        return (!workspace_targets_allowed(cwd, &[]))
            .then_some(H3RequestDenial::UserMemoryMutation);
    }
    if is_advanced_memory_folder_method(method) {
        let folder = param("folder")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty());
        let shared = folder.is_some_and(is_shared_advanced_memory_folder);
        return (folder.is_none() || shared || !workspace_targets_allowed(cwd, &[]))
            .then_some(H3RequestDenial::UserMemoryMutation);
    }

    let (workspace_scope, destinations): (bool, &[&str]) = match method {
        // Rename and delete can also migrate the workspace server's stored credentials.
        "cowork/mcp/server/upsert" | "cowork/mcp/server/delete" => (
            param("source").is_none() || is_workspace(param("source")),
            &[
                ".cowork/mcp-servers.json",
                ".cowork/auth/mcp-credentials.json",
            ],
        ),
        "cowork/mcp/server/setEnabled" => {
            let plugin_scope = param("pluginScope");
            match param("source").and_then(Value::as_str).map(str::trim) {
                Some("workspace") => (
                    plugin_scope.is_none() || is_workspace(plugin_scope),
                    &[".cowork/mcp-servers.json"],
                ),
                Some("plugin") => (is_workspace(plugin_scope), &[".cowork/plugins.json"]),
                _ => return Some(H3RequestDenial::UserMcpConfigMutation),
            }
        }
        _ => return None,
    };
    (!workspace_scope || !workspace_targets_allowed(cwd, destinations))
        .then_some(H3RequestDenial::UserMcpConfigMutation)
}

/// Rejects local-path (or non-remote) extension sources in skill/plugin preview, install, and
/// import requests. Missing or `null` source fields are left to the handler's param validation.
fn local_extension_source_denial(method: &str, params: Option<&Value>) -> Option<H3RequestDenial> {
    let param = |key: &str| params.and_then(|p| p.get(key)).filter(|v| !v.is_null());
    match method {
        "cowork/plugins/install"
        | "cowork/skills/install"
        | "cowork/plugins/install/preview"
        | "cowork/skills/install/preview" => param("sourceInput")
            .is_some_and(|source| {
                !source
                    .as_str()
                    .is_some_and(is_remote_extension_source_input)
            })
            .then_some(H3RequestDenial::LocalExtensionSourceDesktopOnly),
        // External imports always read a local host `sourcePath` (never a remote ref).
        "cowork/import/plugin" | "cowork/import/skill" => param("sourcePath")
            .is_some()
            .then_some(H3RequestDenial::LocalExtensionSourceDesktopOnly),
        _ => None,
    }
}

/// Whether `raw` is a remote `http(s)` URL or GitHub `owner/repo[/subdir][#ref]` shorthand
/// (mirroring `cowork_harness::extensions::remote_source::parse_extension_source` without
/// allowing local paths, traversal segments, Windows drive prefixes, or `file://` URLs).
fn is_remote_extension_source_input(raw: &str) -> bool {
    let trimmed = raw.trim();
    let has_windows_drive =
        matches!(trimmed.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic());
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || matches!(trimmed, "." | ".." | "~")
        || trimmed.starts_with(['/', '\\'])
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with("./")
        || trimmed.starts_with(".\\")
        || trimmed.starts_with("../")
        || trimmed.starts_with("..\\")
        || has_windows_drive
    {
        return false;
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        return matches!(parsed.scheme(), "https" | "http")
            && parsed.host_str().is_some_and(|host| !host.is_empty());
    }
    let path_part = trimmed.split_once('#').map_or(trimmed, |(path, _)| path);
    if path_part.contains(['\\', '?', '%']) {
        return false;
    }
    let mut segments = path_part.split('/');
    let (Some(owner), Some(repo)) = (segments.next(), segments.next()) else {
        return false;
    };
    let repo = repo.trim_end_matches(".git");
    let is_valid_segment = |seg: &str| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    is_valid_segment(owner)
        && is_valid_segment(repo)
        && segments.all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn is_skill_installation_update_method(method: &str) -> bool {
    matches!(
        method,
        "cowork/skills/installation/checkUpdate" | "cowork/skills/installation/update"
    )
}

fn is_advanced_memory_folder_method(method: &str) -> bool {
    matches!(
        method,
        "cowork/memory/advanced/folder/list"
            | "cowork/memory/advanced/folder/upsert"
            | "cowork/memory/advanced/folder/delete"
            | "cowork/memory/advanced/folder/generate"
    )
}

fn is_shared_advanced_memory_folder(folder: &str) -> bool {
    folder.eq_ignore_ascii_case(GLOBAL_MEMORY_FOLDER) || folder.eq_ignore_ascii_case(CHATS_FOLDER)
}

/// Checks H3 request refusals that require `runtime` state:
/// - `cowork/memory/advanced/{upsert,delete,generate}` and
///   `cowork/memory/advanced/folder/{list,upsert,delete,generate}` must stay within `cwd`'s own
///   non-shared `workspace_folder_key()`.
/// - `cowork/skills/installation/checkUpdate` and `cowork/skills/installation/update` take only
///   `installationId`, so they must resolve to a project/workspace-scoped skill inside `cwd`.
/// - `sourceInput` values (such as `owner/repo` shorthand) that look remote syntactically but
///   resolve to an existing path inside `cwd`, since `remote_source::parse_extension_source` checks
///   `cwd.join(trimmed).exists()` before URL or GitHub shorthand parsing.
pub(super) fn get_h3_local_source_denial(
    runtime: &ServerRuntimeState,
    message: &JsonRpcLiteClientMessage,
) -> Option<H3RequestDenial> {
    let (method, params) = match message {
        JsonRpcLiteClientMessage::ClientResponse(_) => return None,
        JsonRpcLiteClientMessage::Request(r) => (r.method.as_str(), r.params.as_ref()),
        JsonRpcLiteClientMessage::Notification(n) => (n.method.as_str(), n.params.as_ref()),
    };
    if matches!(
        method,
        "cowork/memory/advanced/upsert"
            | "cowork/memory/advanced/delete"
            | "cowork/memory/advanced/generate"
    ) || is_advanced_memory_folder_method(method)
    {
        let raw_cwd = params.and_then(|p| p.get("cwd")).and_then(Value::as_str);
        let Ok(cwd) = runtime.resolve_workspace_path(raw_cwd, method) else {
            return Some(H3RequestDenial::UserMemoryMutation);
        };
        if !runtime.is_create_thread_workspace(&cwd) {
            return Some(H3RequestDenial::UserMemoryMutation);
        }
        let expected_folder = runtime
            .advanced_memory_store_for_workspace(&cwd)
            .workspace_folder_key();
        if is_shared_advanced_memory_folder(&expected_folder) {
            return Some(H3RequestDenial::UserMemoryMutation);
        }
        if is_advanced_memory_folder_method(method) {
            let folder = params
                .and_then(|p| p.get("folder"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty());
            if folder != Some(expected_folder.as_str()) {
                return Some(H3RequestDenial::UserMemoryMutation);
            }
        }
        return None;
    }
    if is_skill_installation_update_method(method) {
        let Some(installation_id) = params
            .and_then(|p| p.get("installationId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Some(H3RequestDenial::UserSkillConfigMutation);
        };
        let raw_cwd = params.and_then(|p| p.get("cwd")).and_then(Value::as_str);
        if !workspace_targets_allowed(runtime, raw_cwd, SKILL_CHECK_UPDATE_DESTINATIONS) {
            return Some(H3RequestDenial::UserSkillConfigMutation);
        }
        let Ok(cwd) = runtime.resolve_workspace_path(raw_cwd, method) else {
            return Some(H3RequestDenial::UserSkillConfigMutation);
        };
        let Ok(cfg) = runtime.load_workspace_config(&cwd) else {
            return Some(H3RequestDenial::UserSkillConfigMutation);
        };
        let entry = runtime
            .extension_manager()
            .collect_skill_installations(&cfg)
            .into_iter()
            .find(|i| i.installation_id == installation_id);
        let is_workspace_skill = entry.is_some_and(|e| {
            let root = Path::new(&e.root_dir);
            e.scope == SkillScope::Project.as_str()
                && e.plugin
                    .as_ref()
                    .is_none_or(|p| p.scope == PluginScope::Workspace.as_str())
                && is_inside(&cwd, root)
                && !path_has_link_component(root)
        });
        return (!is_workspace_skill).then_some(H3RequestDenial::UserSkillConfigMutation);
    }
    if !matches!(
        method,
        "cowork/plugins/install"
            | "cowork/skills/install"
            | "cowork/plugins/install/preview"
            | "cowork/skills/install/preview"
    ) {
        return None;
    }
    let source = params
        .and_then(|p| p.get("sourceInput"))
        .and_then(Value::as_str)?
        .trim();
    if source.is_empty() {
        return None;
    }
    let raw_cwd = params.and_then(|p| p.get("cwd")).and_then(Value::as_str);
    let cwd = runtime.resolve_workspace_path(raw_cwd, method).ok()?;
    cwd.join(source)
        .exists()
        .then_some(H3RequestDenial::LocalExtensionSourceDesktopOnly)
}

/// A scope is relative to the requested cwd. Home can itself be a registered workspace,
/// and workspace metadata can be linked to the user layer.
pub(super) fn workspace_targets_allowed(
    runtime: &ServerRuntimeState,
    raw_cwd: Option<&str>,
    destinations: &[&str],
) -> bool {
    let Ok(cwd) = runtime.resolve_workspace_path(raw_cwd, "mobile workspace settings") else {
        return false;
    };
    if !runtime.is_create_thread_workspace(&cwd) {
        return false;
    }
    let user_roots = user_layer_roots(runtime);
    destinations.iter().all(|relative| {
        let target = cwd.join(relative);
        !path_has_link_component(&target)
            && !user_roots
                .iter()
                .any(|root| is_inside(root, &target) || is_inside(&target, root))
    })
}

/// User-layer locations a workspace destination may never reach: user plugins, skills, agent
/// profiles, config, credentials and the user memory database. They are derived the way the
/// server resolves them (`get_ai_coworker_paths` over the runtime home) and, when
/// `COWORK_HOME_OVERRIDE` or `HOME` names a different home, from that home too.
fn user_layer_roots(runtime: &ServerRuntimeState) -> Vec<PathBuf> {
    let mut homes = vec![runtime.homedir.clone()];
    let env_home = resolve_home_dir(&runtime.env, host_platform());
    if env_home != runtime.homedir {
        homes.push(env_home);
    }
    homes
        .iter()
        .flat_map(|home| {
            let paths = get_ai_coworker_paths(Some(home), &runtime.env);
            [
                paths.root_dir.join("plugins"),
                paths.skills_dir.clone(),
                paths.root_dir.join("agent-profiles"),
                user_memory_db_path(&paths.root_dir),
                paths.config_dir.clone(),
                paths.auth_dir.clone(),
                home.join(".agents/plugins"),
                home.join(".agents/skills"),
            ]
        })
        .collect()
}

pub fn apply_trusted_device_permissions(
    runtime: &ServerRuntimeState,
    conn_state: &ConnectionRpcState,
    trusted_device: &H3TrustedDeviceRecord,
) {
    let flags = ConnectionAccessFlags {
        workspace_control_events_allowed: trusted_device.permissions.workspace_settings,
        task_read_allowed: trusted_device.permissions.conversations,
        task_mutation_allowed: trusted_device.permissions.conversations
            && trusted_device.permissions.turns,
    };
    conn_state.set_task_permissions(flags.task_read_allowed, flags.task_mutation_allowed);
    runtime.set_connection_access(&conn_state.connection_id, flags);
}

#[cfg(test)]
mod tests {
    use super::*;
    use MobilePermissionKey::{Conversations, McpAuth, Turns, WorkspaceSettings};
    use serde_json::json;

    #[test]
    fn mobile_rpc_enforces_the_shared_envelope() {
        assert!(
            parse_http_jsonrpc_payload(&json!({
                "jsonrpc": "2.0", "method": "initialize", "id": 1
            }))
            .is_ok()
        );
        for invalid in [
            json!({ "id": 1, "result": {}, "error": { "code": -1, "message": "error" } }),
            json!({ "id": 1, "method": "initialize", "unexpected": true }),
            json!({ "id": 1.5, "method": "initialize" }),
        ] {
            assert!(parse_http_jsonrpc_payload(&invalid).is_err(), "{invalid}");
        }
    }

    fn scope_denial(message: &JsonRpcLiteClientMessage) -> Option<H3RequestDenial> {
        get_h3_request_denial(message, |_, _| true)
    }

    fn request(method: &str, params: Value) -> JsonRpcLiteClientMessage {
        parse_http_jsonrpc_payload(&json!({ "id": 1, "method": method, "params": params })).unwrap()
    }

    fn required(method: &str) -> Vec<MobilePermissionKey> {
        get_required_h3_permissions(&request(method, json!({})))
    }

    #[test]
    fn office_reads_and_edits_require_workspace_settings() {
        for method in [
            "cowork/workspace/office/open",
            "cowork/workspace/office/save",
        ] {
            assert_eq!(required(method), vec![WorkspaceSettings], "{method}");
        }
    }

    #[test]
    fn mcp_methods_that_can_spawn_a_server_command_require_turns() {
        assert_eq!(
            required("cowork/mcp/server/validate"),
            vec![WorkspaceSettings, Turns]
        );
        for method in [
            "cowork/mcp/server/auth/setApiKey",
            "cowork/mcp/server/auth/callback",
        ] {
            assert_eq!(
                required(method),
                vec![McpAuth, WorkspaceSettings, Turns],
                "{method}"
            );
        }
    }

    #[test]
    fn mcp_config_reads_and_edits_need_only_workspace_settings() {
        for method in [
            "cowork/mcp/list",
            "cowork/mcp/servers/read",
            "cowork/mcp/server/upsert",
            "cowork/mcp/server/delete",
            "cowork/mcp/server/setEnabled",
        ] {
            assert_eq!(required(method), vec![WorkspaceSettings], "{method}");
        }
        assert_eq!(required("cowork/mcp/server/auth/authorize"), vec![McpAuth]);
    }

    #[test]
    fn unknown_mcp_methods_fail_closed_to_turns() {
        assert_eq!(
            required("cowork/mcp/server/reconnect"),
            vec![WorkspaceSettings, Turns]
        );
        assert_eq!(
            required("cowork/mcp/server/auth/refresh"),
            vec![McpAuth, WorkspaceSettings, Turns]
        );
    }

    #[test]
    fn user_layer_mcp_edits_are_denied_and_workspace_edits_allowed() {
        let denied = Some(H3RequestDenial::UserMcpConfigMutation);
        for method in ["cowork/mcp/server/upsert", "cowork/mcp/server/delete"] {
            assert_eq!(scope_denial(&request(method, json!({}))), None);
            assert_eq!(
                scope_denial(&request(method, json!({ "source": null }))),
                None
            );
            assert_eq!(
                scope_denial(&request(method, json!({ "source": "workspace" }))),
                None
            );
            for source in [json!("user"), json!(" user "), json!("plugin"), json!(1)] {
                assert_eq!(
                    scope_denial(&request(method, json!({ "source": source }))),
                    denied,
                    "{method} {source}"
                );
            }
        }
        // Params that are not an object carry no source; the handler rejects them itself.
        assert_eq!(
            scope_denial(&request("cowork/mcp/server/upsert", json!([]))),
            None
        );

        let set_enabled =
            |params: Value| scope_denial(&request("cowork/mcp/server/setEnabled", params));
        assert_eq!(set_enabled(json!({ "source": "workspace" })), None);
        assert_eq!(
            set_enabled(json!({ "source": "plugin", "pluginScope": "workspace" })),
            None
        );
        for params in [
            json!({ "source": "user" }),
            json!({ "source": "plugin", "pluginScope": "user" }),
            json!({ "source": "plugin" }),
            json!({ "source": "workspace", "pluginScope": "user" }),
            json!({ "source": "system" }),
            json!({}),
        ] {
            assert_eq!(set_enabled(params.clone()), denied, "{params}");
        }

        // Notifications are checked the same way; other methods and client responses are not.
        let notification = parse_http_jsonrpc_payload(&json!({
            "method": "cowork/mcp/server/upsert",
            "params": { "source": "user" }
        }))
        .unwrap();
        assert_eq!(scope_denial(&notification), denied);
        assert_eq!(
            scope_denial(&request(
                "cowork/mcp/server/validate",
                json!({ "source": "user" })
            )),
            None
        );
        let client_response =
            parse_http_jsonrpc_payload(&json!({ "id": 1, "result": {} })).unwrap();
        assert_eq!(scope_denial(&client_response), None);
    }

    #[test]
    fn user_scoped_skill_additions_are_denied_and_workspace_scoped_allowed() {
        let denied = Some(H3RequestDenial::UserSkillConfigMutation);
        for (method, workspace, user) in [
            ("cowork/skills/install", "project", "global"),
            ("cowork/skills/installation/copy", "project", "global"),
            ("cowork/import/skill", "workspace", "user"),
        ] {
            assert_eq!(
                scope_denial(&request(method, json!({ "targetScope": workspace }))),
                None,
                "{method}"
            );
            for params in [
                json!({ "targetScope": user }),
                json!({ "targetScope": null }),
                json!({}),
                json!({ "targetScope": 1 }),
            ] {
                assert_eq!(
                    scope_denial(&request(method, params.clone())),
                    denied,
                    "{method} {params}"
                );
            }
        }
        // A workspace scope still needs an authorized workspace destination.
        assert_eq!(
            get_h3_request_denial(
                &request("cowork/skills/install", json!({ "targetScope": "project" })),
                |_, _| false
            ),
            denied
        );
        // Changing already-installed skills and previewing a source are not refused (except
        // `installation/update`, which is restricted to workspace skills alongside `checkUpdate`).
        for method in [
            "cowork/skills/enable",
            "cowork/skills/disable",
            "cowork/skills/delete",
            "cowork/skills/install/preview",
        ] {
            assert_eq!(
                scope_denial(&request(method, json!({ "targetScope": "global" }))),
                None,
                "{method}"
            );
        }
    }

    #[test]
    fn session_state_routes_require_conversation_grants() {
        assert_eq!(
            required("cowork/session/harnessContext/get"),
            vec![Conversations]
        );
        for method in [
            "cowork/session/delete",
            "cowork/session/title/set",
            "cowork/session/harnessContext/set",
            "cowork/session/model/set",
            "cowork/session/usageBudget/set",
            "cowork/session/file/upload",
        ] {
            assert_eq!(required(method), vec![Conversations, Turns], "{method}");
        }
    }

    #[test]
    fn subprocess_and_model_job_routes_require_turns() {
        for method in [
            "cowork/provider/lmstudio/local/start",
            "cowork/provider/codexAppServer/update",
            "cowork/provider/runtime/update",
            "cowork/skills/improvement/run",
            "cowork/skills/improvement/restore",
            "cowork/workspace/presentation/preview",
        ] {
            assert_eq!(required(method), vec![WorkspaceSettings, Turns], "{method}");
        }
        for method in [
            "cowork/memory/advanced/generate",
            "cowork/memory/advanced/folder/generate",
        ] {
            assert_eq!(
                required(method),
                vec![WorkspaceSettings, Conversations, Turns],
                "{method}"
            );
        }
        // Neighbouring reads keep their previous grants.
        assert_eq!(
            required("cowork/provider/lmstudio/local/status"),
            vec![WorkspaceSettings]
        );
        assert_eq!(
            required("cowork/skills/improvement/status"),
            vec![WorkspaceSettings]
        );
        assert_eq!(
            required("cowork/memory/advanced/list"),
            vec![WorkspaceSettings]
        );
        assert!(required("cowork/provider/codexAppServer/status").is_empty());
        assert!(required("cowork/provider/runtime/status").is_empty());
    }

    #[test]
    fn libreoffice_smoke_check_requires_turns() {
        let check = |params: Value| {
            get_required_h3_permissions(&request("cowork/runtime/libreoffice/check", params))
        };
        for params in [
            json!({}),
            json!({ "smoke": false }),
            json!({ "smoke": null }),
            json!({ "cwd": "/tmp" }),
        ] {
            assert!(check(params.clone()).is_empty(), "{params}");
        }
        for params in [
            json!({ "smoke": true }),
            json!({ "smoke": "true" }),
            json!({ "smoke": 1 }),
        ] {
            assert_eq!(check(params.clone()), vec![Turns], "{params}");
        }
    }

    #[test]
    fn conversation_import_requires_conversations_and_import_is_desktop_only() {
        for method in [
            "cowork/conversationImport/sources/list",
            "cowork/conversationImport/preview",
            "cowork/conversationImport/workspaceMappings/validate",
        ] {
            assert_eq!(
                required(method),
                vec![WorkspaceSettings, Conversations],
                "{method}"
            );
            assert_eq!(scope_denial(&request(method, json!({}))), None, "{method}");
        }
        for method in [
            "cowork/conversationImport/import",
            "cowork/conversationImport/future",
        ] {
            assert_eq!(
                required(method),
                vec![WorkspaceSettings, Conversations, Turns],
                "{method}"
            );
        }
        assert_eq!(
            scope_denial(&request("cowork/conversationImport/import", json!({}))),
            Some(H3RequestDenial::ConversationImportDesktopOnly)
        );
    }

    #[test]
    fn user_agent_profile_changes_are_denied_and_workspace_changes_allowed() {
        let denied = Some(H3RequestDenial::UserAgentProfileConfigMutation);
        let cases = [
            (
                "cowork/agentProfiles/upsert",
                json!({ "profile": { "scope": "workspace", "id": "p" } }),
                json!({ "profile": { "scope": "global", "id": "p" } }),
            ),
            (
                "cowork/agentProfiles/delete",
                json!({ "scope": "workspace", "id": "p" }),
                json!({ "scope": "global", "id": "p" }),
            ),
            (
                "cowork/agentProfiles/copy",
                json!({ "copy": { "sourceRef": "global:p", "targetScope": "workspace" } }),
                json!({ "copy": { "sourceRef": "workspace:p", "targetScope": "global" } }),
            ),
        ];
        for (method, workspace, global) in cases {
            assert_eq!(
                scope_denial(&request(method, workspace.clone())),
                None,
                "{method}"
            );
            assert_eq!(scope_denial(&request(method, global)), denied, "{method}");
            // A missing scope fails closed.
            assert_eq!(
                scope_denial(&request(method, json!({}))),
                denied,
                "{method}"
            );
            // A workspace scope still needs an authorized workspace destination.
            assert_eq!(
                get_h3_request_denial(&request(method, workspace), |_, _| false),
                denied,
                "{method}"
            );
        }
        let availability = request(
            "cowork/agentProfiles/workspaceAvailability/set",
            json!({ "id": "p", "disabled": true }),
        );
        assert_eq!(scope_denial(&availability), None);
        assert_eq!(get_h3_request_denial(&availability, |_, _| false), denied);
        assert_eq!(
            scope_denial(&request("cowork/agentProfiles/catalog/read", json!({}))),
            None
        );
        assert_eq!(
            scope_denial(&request(
                "cowork/agentProfiles/rename",
                json!({ "scope": "workspace" })
            )),
            denied
        );
    }

    #[test]
    fn user_memory_changes_are_denied_and_workspace_changes_allowed() {
        let denied = Some(H3RequestDenial::UserMemoryMutation);
        for method in ["cowork/memory/upsert", "cowork/memory/delete"] {
            let workspace = request(method, json!({ "scope": "workspace", "id": "hot" }));
            assert_eq!(scope_denial(&workspace), None, "{method}");
            assert_eq!(
                get_h3_request_denial(&workspace, |_, _| false),
                denied,
                "{method}"
            );
            for params in [
                json!({ "scope": "user", "id": "hot" }),
                json!({ "id": "hot" }),
                json!({ "scope": null }),
            ] {
                assert_eq!(
                    scope_denial(&request(method, params.clone())),
                    denied,
                    "{method} {params}"
                );
            }
        }
        assert_eq!(
            scope_denial(&request("cowork/memory/list", json!({ "scope": "user" }))),
            None
        );
    }

    #[test]
    fn user_scoped_plugin_changes_are_denied_and_workspace_scoped_allowed() {
        let denied = Some(H3RequestDenial::UserPluginConfigMutation);
        for (method, key) in [
            ("cowork/plugins/install", "targetScope"),
            ("cowork/import/plugin", "targetScope"),
            ("cowork/plugins/update", "scope"),
            ("cowork/plugins/checkUpdate", "scope"),
            ("cowork/plugins/enable", "scope"),
            ("cowork/plugins/disable", "scope"),
            ("cowork/plugins/delete", "scope"),
        ] {
            assert_eq!(
                scope_denial(&request(method, json!({ key: "workspace" }))),
                None,
                "{method}"
            );
            // An omitted scope can resolve to a user plugin, so it fails closed too.
            for params in [
                json!({ key: "user" }),
                json!({ key: null }),
                json!({}),
                json!({ key: 1 }),
            ] {
                assert_eq!(
                    scope_denial(&request(method, params.clone())),
                    denied,
                    "{method} {params}"
                );
            }
        }
        // Previews only read the source.
        assert_eq!(
            scope_denial(&request(
                "cowork/plugins/install/preview",
                json!({ "targetScope": "user" })
            )),
            None
        );
    }

    #[test]
    fn session_config_set_requires_workspace_settings_and_conversations() {
        assert_eq!(
            required("cowork/session/config/set"),
            vec![WorkspaceSettings, Conversations]
        );
    }

    #[test]
    fn session_config_set_denies_user_global_keys_and_allows_workspace_keys() {
        let denied = Some(H3RequestDenial::UserConfigMutation);
        assert_eq!(
            H3RequestDenial::UserConfigMutation.reason(),
            "userConfigReadOnly"
        );
        for &key in USER_GLOBAL_SESSION_CONFIG_KEYS {
            for value in [json!(true), json!(false), json!(null), json!("x")] {
                assert_eq!(
                    scope_denial(&request(
                        "cowork/session/config/set",
                        json!({ "threadId": "t-1", "config": { key: value } })
                    )),
                    denied,
                    "{key}"
                );
            }
        }
        // Mixing a global key with workspace/session keys is still denied, including notifications.
        assert_eq!(
            scope_denial(&request(
                "cowork/session/config/set",
                json!({
                    "threadId": "t-1",
                    "config": { "enableMemory": true, "advancedMemory": true }
                })
            )),
            denied
        );
        let notification = parse_http_jsonrpc_payload(&json!({
            "method": "cowork/session/config/set",
            "params": { "threadId": "t-1", "config": { "observabilityEnabled": false } }
        }))
        .unwrap();
        assert_eq!(scope_denial(&notification), denied);

        // Workspace- and session-scoped keys stay allowed; malformed params are left to the handler.
        for params in [
            json!({
                "threadId": "t-1",
                "config": {
                    "enableMemory": true,
                    "userName": "Alex",
                    "userProfile": { "work": "eng" },
                    "toolCalling": { "codeMode": true },
                    "providerOptions": { "openai": { "reasoningEffort": "high" } }
                }
            }),
            json!({ "threadId": "t-1", "config": {} }),
            json!({ "threadId": "t-1" }),
        ] {
            assert_eq!(
                scope_denial(&request("cowork/session/config/set", params.clone())),
                None,
                "{params}"
            );
        }
    }

    #[test]
    fn marketplace_mutations_are_desktop_only_and_reads_allowed() {
        let denied = Some(H3RequestDenial::UserMarketplaceConfigMutation);
        assert_eq!(
            H3RequestDenial::UserMarketplaceConfigMutation.reason(),
            "userMarketplaceConfigReadOnly"
        );
        assert_eq!(
            scope_denial(&request(
                "cowork/marketplaces/add",
                json!({ "sourceInput": "org/repo" })
            )),
            denied
        );
        assert_eq!(
            scope_denial(&request(
                "cowork/marketplaces/remove",
                json!({ "id": "org/repo" })
            )),
            denied
        );
        assert_eq!(
            scope_denial(&request("cowork/marketplaces/read", json!({}))),
            None
        );
        assert_eq!(
            scope_denial(&request(
                "cowork/marketplaces/detail",
                json!({ "id": "org/repo" })
            )),
            None
        );
    }

    #[test]
    fn session_defaults_apply_requires_conversations_only_with_thread_id() {
        let check = |params: Value| {
            get_required_h3_permissions(&request("cowork/session/defaults/apply", params))
        };
        for params in [
            json!({}),
            json!({ "threadId": null }),
            json!({ "provider": "openai", "model": "gpt-5" }),
        ] {
            assert_eq!(check(params.clone()), vec![WorkspaceSettings], "{params}");
        }
        for params in [
            json!({ "threadId": "t-1" }),
            json!({ "threadId": "" }),
            json!({ "threadId": 1 }),
        ] {
            assert_eq!(
                check(params.clone()),
                vec![WorkspaceSettings, Conversations],
                "{params}"
            );
        }
    }

    #[test]
    fn session_defaults_apply_denies_user_global_keys_and_allows_workspace_keys() {
        let denied = Some(H3RequestDenial::UserConfigMutation);
        for &key in USER_GLOBAL_SESSION_CONFIG_KEYS {
            for params in [
                json!({ "config": { key: true } }),
                json!({ "threadId": "t-1", "config": { key: false } }),
                json!({ "config": { key: null } }),
            ] {
                assert_eq!(
                    scope_denial(&request("cowork/session/defaults/apply", params.clone())),
                    denied,
                    "{key} {params}"
                );
            }
        }
        let notification = parse_http_jsonrpc_payload(&json!({
            "method": "cowork/session/defaults/apply",
            "params": { "config": { "enableMemory": true, "observabilityEnabled": false } }
        }))
        .unwrap();
        assert_eq!(scope_denial(&notification), denied);

        for params in [
            json!({
                "provider": "openai",
                "model": "gpt-5",
                "config": { "enableMemory": true, "userName": "Alex" }
            }),
            json!({ "config": {} }),
            json!({}),
        ] {
            assert_eq!(
                scope_denial(&request("cowork/session/defaults/apply", params.clone())),
                None,
                "{params}"
            );
        }
    }

    #[test]
    fn openai_native_connectors_require_turns_and_set_enabled_is_desktop_only() {
        for method in [
            "cowork/connectors/openai-native/list",
            "cowork/connectors/openai-native/refresh",
        ] {
            assert_eq!(required(method), vec![WorkspaceSettings, Turns], "{method}");
            assert_eq!(scope_denial(&request(method, json!({}))), None, "{method}");
        }
        assert_eq!(
            scope_denial(&request(
                "cowork/connectors/openai-native/setEnabled",
                json!({ "connectorId": "gmail", "enabled": true })
            )),
            Some(H3RequestDenial::UserConfigMutation)
        );
    }

    #[test]
    fn provider_model_and_custom_model_mutations_are_desktop_only() {
        let denied = Some(H3RequestDenial::UserConfigMutation);
        for method in [
            "cowork/provider/customModel/add",
            "cowork/provider/customModel/delete",
            "cowork/provider/model/setEnabled",
            "cowork/provider/model/resetEnabled",
            "cowork/provider/model/setCompaction",
        ] {
            assert_eq!(
                scope_denial(&request(method, json!({}))),
                denied,
                "{method}"
            );
        }
        let notification = parse_http_jsonrpc_payload(&json!({
            "method": "cowork/provider/customModel/add",
            "params": { "provider": "openai", "modelId": "custom" }
        }))
        .unwrap();
        assert_eq!(scope_denial(&notification), denied);
    }

    #[test]
    fn local_extension_sources_are_denied_and_remote_sources_allowed() {
        let denied = Some(H3RequestDenial::LocalExtensionSourceDesktopOnly);
        assert_eq!(
            H3RequestDenial::LocalExtensionSourceDesktopOnly.reason(),
            "localExtensionSourceDesktopOnly"
        );
        let local_sources = [
            "/etc/passwd",
            "  /etc/passwd  ",
            "~/secret",
            "~\\secret",
            "~",
            "./local",
            ".\\local",
            "../local",
            "..\\local",
            ".",
            "..",
            "\\server\\share",
            "\\\\server\\share",
            "C:\\Users\\alice\\plugin",
            "C:/Users/alice/plugin",
            "c:relative",
            "file:///etc/passwd",
            "file://github.com/org/repo",
            "ftp://github.com/org/repo",
            "single-dir",
            "org/repo/..",
            "org/repo/sub/../etc",
            "org\\repo",
            "org/",
            "org/.git",
            "",
            "   ",
            "https://github.com/org/repo\0",
        ];
        let remote_sources = [
            "https://github.com/org/repo",
            "  https://github.com/org/repo  ",
            "http://github.com/org/repo/tree/main",
            "https://raw.githubusercontent.com/org/repo/main/SKILL.md",
            "https://skills.sh/org/repo/my-skill",
            "org/repo",
            "org/repo.git",
            "org/repo#main",
            "org/repo/skills/my-skill#v1.0",
        ];
        for (method, scope) in [
            ("cowork/plugins/install", "workspace"),
            ("cowork/skills/install", "project"),
            ("cowork/plugins/install/preview", "user"),
            ("cowork/skills/install/preview", "global"),
        ] {
            for src in local_sources {
                assert_eq!(
                    scope_denial(&request(
                        method,
                        json!({ "targetScope": scope, "sourceInput": src })
                    )),
                    denied,
                    "{method} {src:?}"
                );
            }
            assert_eq!(
                scope_denial(&request(
                    method,
                    json!({ "targetScope": scope, "sourceInput": 123 })
                )),
                denied,
                "{method} non-string"
            );
            for src in remote_sources {
                assert_eq!(
                    scope_denial(&request(
                        method,
                        json!({ "targetScope": scope, "sourceInput": src })
                    )),
                    None,
                    "{method} {src:?}"
                );
            }
        }

        // Scope and destination checks still report their user-layer reason first.
        assert_eq!(
            scope_denial(&request(
                "cowork/plugins/install",
                json!({ "targetScope": "user", "sourceInput": "/tmp/plugin" })
            )),
            Some(H3RequestDenial::UserPluginConfigMutation)
        );
        assert_eq!(
            get_h3_request_denial(
                &request(
                    "cowork/plugins/install",
                    json!({ "targetScope": "workspace", "sourceInput": "/tmp/plugin" })
                ),
                |_, _| false
            ),
            Some(H3RequestDenial::UserPluginConfigMutation)
        );
        assert_eq!(
            scope_denial(&request(
                "cowork/skills/install",
                json!({ "targetScope": "global", "sourceInput": "/tmp/skill" })
            )),
            Some(H3RequestDenial::UserSkillConfigMutation)
        );
        assert_eq!(
            get_h3_request_denial(
                &request(
                    "cowork/skills/install",
                    json!({ "targetScope": "project", "sourceInput": "/tmp/skill" })
                ),
                |_, _| false
            ),
            Some(H3RequestDenial::UserSkillConfigMutation)
        );

        // External imports read host paths directly, so any supplied `sourcePath` is denied once
        // the workspace-scope check passes; user-scope imports keep their user-layer reason.
        for (method, user_denial) in [
            (
                "cowork/import/plugin",
                H3RequestDenial::UserPluginConfigMutation,
            ),
            (
                "cowork/import/skill",
                H3RequestDenial::UserSkillConfigMutation,
            ),
        ] {
            for src in ["/tmp/ext", "org/repo"] {
                assert_eq!(
                    scope_denial(&request(
                        method,
                        json!({ "targetScope": "workspace", "sourcePath": src })
                    )),
                    denied,
                    "{method} {src}"
                );
            }
            assert_eq!(
                scope_denial(&request(
                    method,
                    json!({ "targetScope": "user", "sourcePath": "/tmp/ext" })
                )),
                Some(user_denial),
                "{method} user"
            );
        }
    }

    #[test]
    fn advanced_memory_mutations_enforce_workspace_scope_and_deny_shared_folders() {
        let denied = Some(H3RequestDenial::UserMemoryMutation);
        for method in [
            "cowork/memory/advanced/upsert",
            "cowork/memory/advanced/delete",
            "cowork/memory/advanced/generate",
        ] {
            let msg = request(method, json!({}));
            assert_eq!(scope_denial(&msg), None, "{method}");
            assert_eq!(
                get_h3_request_denial(&msg, |_, _| false),
                denied,
                "{method}"
            );
        }
        for method in [
            "cowork/memory/advanced/folder/list",
            "cowork/memory/advanced/folder/upsert",
            "cowork/memory/advanced/folder/delete",
            "cowork/memory/advanced/folder/generate",
        ] {
            let workspace_folder = request(method, json!({ "folder": "ws-1234567890ab" }));
            assert_eq!(scope_denial(&workspace_folder), None, "{method}");
            assert_eq!(
                get_h3_request_denial(&workspace_folder, |_, _| false),
                denied,
                "{method}"
            );
            for params in [
                json!({ "folder": "_global" }),
                json!({ "folder": " _global " }),
                json!({ "folder": "_GLOBAL" }),
                json!({ "folder": "(chats)" }),
                json!({ "folder": " (chats) " }),
                json!({ "folder": "(CHATS)" }),
                json!({ "folder": "" }),
                json!({ "folder": "   " }),
                json!({ "folder": null }),
                json!({ "folder": 1 }),
                json!({}),
            ] {
                assert_eq!(
                    scope_denial(&request(method, params.clone())),
                    denied,
                    "{method} {params}"
                );
            }
        }
        assert_eq!(
            scope_denial(&request(
                "cowork/memory/advanced/list",
                json!({ "folder": "_global" })
            )),
            None,
            "cowork/memory/advanced/list"
        );
    }

    #[test]
    fn check_update_request_denials_require_workspace_targets_and_valid_skill_ids() {
        let mut seen_destinations: Vec<String> = Vec::new();
        let plugin_msg = request(
            "cowork/plugins/checkUpdate",
            json!({ "pluginId": "p", "scope": "workspace" }),
        );
        assert_eq!(
            get_h3_request_denial(&plugin_msg, |_, dests| {
                seen_destinations = dests.iter().map(|d| (*d).to_owned()).collect();
                false
            }),
            Some(H3RequestDenial::UserPluginConfigMutation)
        );
        assert_eq!(seen_destinations, vec![".cowork/plugins"]);

        let skill_denied = Some(H3RequestDenial::UserSkillConfigMutation);
        for method in [
            "cowork/skills/installation/checkUpdate",
            "cowork/skills/installation/update",
        ] {
            let valid_skill = request(method, json!({ "installationId": "uuid-1" }));
            assert_eq!(scope_denial(&valid_skill), None, "{method}");
            assert_eq!(
                get_h3_request_denial(&valid_skill, |_, _| false),
                skill_denied,
                "{method}"
            );
            for params in [
                json!({}),
                json!({ "installationId": null }),
                json!({ "installationId": "" }),
                json!({ "installationId": "   " }),
                json!({ "installationId": 1 }),
                json!({ "installationId": "built-in:memories" }),
                json!({ "installationId": "plugin:user:p:s" }),
            ] {
                assert_eq!(
                    scope_denial(&request(method, params.clone())),
                    skill_denied,
                    "{method} {params}"
                );
            }
        }
    }

    async fn test_runtime(root: &Path) -> (std::sync::Arc<ServerRuntimeState>, PathBuf, PathBuf) {
        use std::collections::HashMap;
        use std::sync::Arc;

        use cowork_config::canonicalize_sync;
        use cowork_storage::{SessionDb, SessionDbOptions, ThreadJournal};

        let workspace = root.join("workspace");
        let home = root.join("home");
        let builtin = root.join("builtin");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&builtin).unwrap();
        let workspace = canonicalize_sync(&workspace);
        let home = canonicalize_sync(&home);
        let builtin = canonicalize_sync(&builtin);
        let home_str = home.to_string_lossy().into_owned();
        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home_str.clone());
        env.insert("USERPROFILE".to_owned(), home_str.clone());
        env.insert("COWORK_HOME_OVERRIDE".to_owned(), home_str);

        let session_db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: root.to_path_buf(),
                db_path: Some(root.join("sessions.db")),
                sessions_dir: root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .expect("open session db"),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&session_db)));
        let runtime = Arc::new(ServerRuntimeState::new(
            workspace.clone(),
            home.clone(),
            builtin,
            env,
            false,
            session_db,
            journal,
            None,
            None,
            None,
            false,
            16,
        ));
        (runtime, workspace, home)
    }

    #[tokio::test]
    async fn advanced_memory_runtime_denial_requires_own_non_shared_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (runtime, workspace, home) = test_runtime(tmp.path()).await;
        let cwd = workspace.to_string_lossy().into_owned();
        let own_folder = runtime
            .advanced_memory_store_for_workspace(&workspace)
            .workspace_folder_key();
        let denied = Some(H3RequestDenial::UserMemoryMutation);

        for method in [
            "cowork/memory/advanced/upsert",
            "cowork/memory/advanced/delete",
            "cowork/memory/advanced/generate",
        ] {
            assert_eq!(
                get_h3_local_source_denial(&runtime, &request(method, json!({ "cwd": cwd }))),
                None,
                "{method}"
            );
            assert_eq!(
                get_h3_local_source_denial(&runtime, &request(method, json!({}))),
                None,
                "{method} default cwd"
            );
        }

        for method in [
            "cowork/memory/advanced/folder/list",
            "cowork/memory/advanced/folder/upsert",
            "cowork/memory/advanced/folder/delete",
            "cowork/memory/advanced/folder/generate",
        ] {
            assert_eq!(
                get_h3_local_source_denial(
                    &runtime,
                    &request(method, json!({ "cwd": cwd, "folder": own_folder }))
                ),
                None,
                "{method} own folder"
            );
            assert_eq!(
                get_h3_local_source_denial(
                    &runtime,
                    &request(
                        method,
                        json!({ "cwd": cwd, "folder": format!(" {own_folder} ") })
                    )
                ),
                None,
                "{method} trimmed own folder"
            );
            for params in [
                json!({ "cwd": cwd, "folder": "other-0123456789ab" }),
                json!({ "cwd": cwd, "folder": "_global" }),
                json!({ "cwd": cwd, "folder": "(chats)" }),
                json!({ "cwd": cwd }),
            ] {
                assert_eq!(
                    get_h3_local_source_denial(&runtime, &request(method, params.clone())),
                    denied,
                    "{method} {params}"
                );
            }
        }

        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside = cowork_config::canonicalize_sync(&outside)
            .to_string_lossy()
            .into_owned();
        for method in [
            "cowork/memory/advanced/upsert",
            "cowork/memory/advanced/delete",
            "cowork/memory/advanced/generate",
        ] {
            assert_eq!(
                get_h3_local_source_denial(&runtime, &request(method, json!({ "cwd": outside }))),
                denied,
                "{method} outside"
            );
        }

        let chat_dir = cowork_config::get_one_off_chats_root(&home).join("chat-1");
        std::fs::create_dir_all(&chat_dir).unwrap();
        let chat_cwd = cowork_config::canonicalize_sync(&chat_dir)
            .to_string_lossy()
            .into_owned();
        for method in [
            "cowork/memory/advanced/upsert",
            "cowork/memory/advanced/delete",
            "cowork/memory/advanced/generate",
        ] {
            assert_eq!(
                get_h3_local_source_denial(&runtime, &request(method, json!({ "cwd": chat_cwd }))),
                denied,
                "{method} chat_cwd"
            );
        }
        assert_eq!(
            get_h3_local_source_denial(
                &runtime,
                &request(
                    "cowork/memory/advanced/folder/upsert",
                    json!({ "cwd": chat_cwd, "folder": "(chats)" })
                )
            ),
            denied
        );
    }

    #[tokio::test]
    async fn skill_check_update_runtime_denial_allows_only_workspace_installations() {
        let tmp = tempfile::tempdir().unwrap();
        let (runtime, workspace, home) = test_runtime(tmp.path()).await;
        let cwd = workspace.to_string_lossy().into_owned();
        let write_skill = |dir: &Path, name: &str, id: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: test\n---\nBody\n"),
            )
            .unwrap();
            std::fs::write(
                dir.join(".cowork-skill.json"),
                json!({
                    "version": 1,
                    "installationId": id,
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
        };
        write_skill(
            &workspace.join(".cowork/skills/proj-skill"),
            "proj-skill",
            "proj-skill-1",
        );
        write_skill(
            &home.join(".cowork/skills/global-skill"),
            "global-skill",
            "global-skill-1",
        );

        for method in [
            "cowork/skills/installation/checkUpdate",
            "cowork/skills/installation/update",
        ] {
            assert_eq!(
                get_h3_local_source_denial(
                    &runtime,
                    &request(
                        method,
                        json!({ "cwd": cwd, "installationId": "proj-skill-1" })
                    )
                ),
                None,
                "{method}"
            );
            for id in ["global-skill-1", "unknown-skill-id"] {
                assert_eq!(
                    get_h3_local_source_denial(
                        &runtime,
                        &request(method, json!({ "cwd": cwd, "installationId": id }))
                    ),
                    Some(H3RequestDenial::UserSkillConfigMutation),
                    "{method} {id}"
                );
            }
        }
    }
}
