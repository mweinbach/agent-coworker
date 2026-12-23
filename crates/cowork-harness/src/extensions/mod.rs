pub mod remote_source;
pub mod source_hash;
pub mod types;
pub mod watcher;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use chrono::Utc;
use cowork_config::{
    AgentConfig, FileLockOptions, canonicalize_sync, file_lock_root_for_cowork_home,
    harden_private_file_sync, with_file_lock_sync_string, write_text_file_atomic,
};
use cowork_mcp::plugin_overrides::{
    DiscoveredPluginRoot, PluginEnableOverride, PluginScope, discover_installed_plugin_roots,
    mutate_plugin_overrides, plugin_skill_override_key, read_plugin_overrides,
};
use cowork_storage::safe_open::{open_no_follow, restore_blocking_mode};
use cowork_tools::replaced_skills::{
    global_skill_replacement, marketplace_plugin_is_built_in, plugin_skill_replacement,
};
use cowork_tools::{
    DiscoveredSkill, SkillScope, discover_skills_for_config, parse_and_validate_skill_md,
    read_confined_text_file, read_skill_md_confined, resolve_scoped_skill_dir,
};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use remote_source::materialize_source_with_policy;
pub use remote_source::{materialize_source, parse_extension_source};
pub use source_hash::{
    compute_source_root_hash, copy_dir_confined, unmanaged_skill_installation_id,
};
pub use types::*;
pub use watcher::SkillMutationBus;

pub const BUILTIN_MARKETPLACE_ID: &str = "mweinbach/cowork-skills-plugins";
pub const DEFAULT_MARKETPLACE_PATH: &str = ".agents/plugins/marketplace.json";

/// `~/.cowork/config/marketplaces.json` document version (TS `MARKETPLACES_FILE_VERSION`).
const MARKETPLACES_FILE_VERSION: u64 = 1;
/// TS `normalizePersistedEntry` substitutes `new Date(0).toISOString()` for a missing `addedAt`.
const MISSING_MARKETPLACE_ADDED_AT: &str = "1970-01-01T00:00:00.000Z";

/// A configured marketplace source (TS `ConfiguredMarketplace`).
///
/// The id is never trusted from disk: like TS `marketplaceIdForRepo`, it is always derived from
/// `repo` (trimmed, lowercased), so legacy TS files that never persisted `id` decode the same way
/// as Rust-written ones.
#[derive(Debug, Clone)]
struct StoredMarketplaceRecord {
    id: String,
    repo: String,
    git_ref: String,
    marketplace_path: String,
    built_in: bool,
    /// `None` only for the built-in marketplace (TS omits `addedAt` for it).
    added_at: Option<String>,
}

/// On-disk entry. A superset of TS `PersistedMarketplaceEntry` (`repo`, `ref`, `marketplacePath`,
/// `addedAt`): the extra `id` is ignored by TS and keeps earlier Rust builds of this file decoding.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedMarketplaceEntry<'a> {
    id: &'a str,
    repo: &'a str,
    #[serde(rename = "ref")]
    git_ref: &'a str,
    marketplace_path: &'a str,
    added_at: &'a str,
}

#[derive(Debug, Serialize)]
struct PersistedMarketplacesFile<'a> {
    version: u64,
    marketplaces: Vec<PersistedMarketplaceEntry<'a>>,
}

/// TS `marketplaceIdForRepo`.
fn marketplace_id_for_repo(repo: &str) -> String {
    repo.trim().to_lowercase()
}

/// TS `isValidRepoSlug`: `^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$` excluding `.` and `..` segments.
fn is_valid_marketplace_repo_slug(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        remote_source::is_valid_github_segment(owner)
            && remote_source::is_valid_github_segment(name)
    })
}

fn non_empty_trimmed_str<'a>(
    record: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a str> {
    record
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// TS `normalizePersistedEntry`: one invalid element is skipped instead of failing the file.
fn normalize_persisted_marketplace_entry(value: &Value) -> Option<StoredMarketplaceRecord> {
    let record = value.as_object()?;
    let repo = record.get("repo").and_then(Value::as_str)?.trim();
    if !is_valid_marketplace_repo_slug(repo) {
        return None;
    }
    let git_ref = non_empty_trimmed_str(record, "ref").unwrap_or("main");
    if remote_source::validate_git_ref(git_ref).is_err() {
        return None;
    }
    let marketplace_path =
        non_empty_trimmed_str(record, "marketplacePath").unwrap_or(DEFAULT_MARKETPLACE_PATH);
    if remote_source::validate_relative_repo_path("marketplacePath", marketplace_path).is_err() {
        return None;
    }
    Some(StoredMarketplaceRecord {
        id: marketplace_id_for_repo(repo),
        repo: repo.to_owned(),
        git_ref: git_ref.to_owned(),
        marketplace_path: marketplace_path.to_owned(),
        built_in: false,
        added_at: Some(
            record
                .get("addedAt")
                .and_then(Value::as_str)
                .unwrap_or(MISSING_MARKETPLACE_ADDED_AT)
                .to_owned(),
        ),
    })
}

/// Decodes `marketplaces.json` (TS `readPersistedMarketplaces`), deduping by derived id and
/// dropping any entry that shadows the built-in marketplace.
///
/// Unlike TS, a document that is not JSON or has an unrecognized shape/version is an error rather
/// than an empty list, so read-modify-write callers never overwrite a file they could not read.
fn parse_marketplaces_document(raw: &str) -> Result<Vec<StoredMarketplaceRecord>, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|e| format!("invalid JSON: {e}"))?;
    let Some(record) = parsed.as_object() else {
        return Err("expected a JSON object".to_owned());
    };
    if let Some(version) = record.get("version")
        && version.as_f64() != Some(MARKETPLACES_FILE_VERSION as f64)
    {
        return Err(format!("unsupported version {version}"));
    }
    let candidates = match record.get("marketplaces") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err("`marketplaces` must be an array".to_owned()),
    };
    let builtin_id = marketplace_id_for_repo(BUILTIN_MARKETPLACE_ID);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for candidate in candidates {
        let Some(entry) = normalize_persisted_marketplace_entry(candidate) else {
            continue;
        };
        if entry.id == builtin_id || !seen.insert(entry.id.clone()) {
            continue;
        }
        out.push(entry);
    }
    Ok(out)
}

fn marketplaces_file_path(cfg: &AgentConfig) -> PathBuf {
    cfg.user_cowork_dir.join("config").join("marketplaces.json")
}

/// A missing file is an empty registry; any other read failure or an undecodable document is an
/// error so that add/remove never clobber user marketplaces they could not read.
fn try_read_persisted_marketplaces(path: &Path) -> Result<Vec<StoredMarketplaceRecord>, String> {
    let raw = match read_extension_text_bounded(path, MAX_PLUGIN_MANIFEST_BYTES) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "Failed to read marketplace registry at {}: {e}",
                path.display()
            ));
        }
    };
    parse_marketplaces_document(&raw).map_err(|e| {
        format!(
            "Invalid marketplace registry at {}: {e}. Fix or remove the file to continue.",
            path.display()
        )
    })
}

fn write_persisted_marketplaces(
    path: &Path,
    entries: &[StoredMarketplaceRecord],
) -> Result<(), String> {
    let doc = PersistedMarketplacesFile {
        version: MARKETPLACES_FILE_VERSION,
        marketplaces: entries
            .iter()
            .map(|m| PersistedMarketplaceEntry {
                id: &m.id,
                repo: &m.repo,
                git_ref: &m.git_ref,
                marketplace_path: &m.marketplace_path,
                added_at: m
                    .added_at
                    .as_deref()
                    .unwrap_or(MISSING_MARKETPLACE_ADDED_AT),
            })
            .collect(),
    };
    let serialized = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    write_text_file_atomic(path, &format!("{serialized}\n"), Some(0o600))
        .map_err(|e| e.to_string())?;
    harden_private_file_sync(path);
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMarketplaceJson {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    interface: Option<RemoteMarketplaceInterface>,
    #[serde(default)]
    plugins: Vec<RemoteMarketplacePluginItem>,
    #[serde(default)]
    skills: Vec<RemoteMarketplaceSkillItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMarketplaceInterface {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMarketplacePluginItem {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    source: Option<Value>,
    #[serde(default)]
    source_hash: Option<String>,
    #[serde(default)]
    authentication: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMarketplaceSkillItem {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    source: Option<Value>,
    #[serde(default)]
    source_hash: Option<String>,
}

#[derive(Clone)]
pub struct ExtensionManager {
    env: HashMap<String, String>,
}

impl ExtensionManager {
    pub fn new(env: HashMap<String, String>) -> Self {
        Self { env }
    }

    pub fn homedir_for(cfg: &AgentConfig) -> PathBuf {
        cfg.user_cowork_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cfg.user_cowork_dir.clone())
    }

    fn run_locked<R, F>(&self, cfg: &AgentConfig, lock_name: &str, f: F) -> Result<R, String>
    where
        F: FnOnce() -> Result<R, String>,
    {
        let lock_target = cfg.user_cowork_dir.join("locks").join(lock_name);
        let lock_root = file_lock_root_for_cowork_home(&cfg.user_cowork_dir);
        with_file_lock_sync_string(
            &lock_target,
            f,
            FileLockOptions {
                lock_root: Some(lock_root),
                ..Default::default()
            },
        )
    }

    fn record_trusted_workspace_local_origins(
        &self,
        cfg: &AgentConfig,
        entries: &[(String, String)],
    ) {
        let filtered: Vec<&(String, String)> = entries
            .iter()
            .filter(|(_, src)| !src.trim().is_empty() && !is_unc_or_device_path(src))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let ws_key = workspace_origin_root_key(cfg);
        let path = trusted_workspace_origins_path(cfg);
        let _ = self.run_locked(cfg, "trusted-workspace-origins", || {
            let mut store = read_trusted_workspace_origins(cfg);
            let ws_map = store.workspaces.entry(ws_key.clone()).or_default();
            for (key, src) in &filtered {
                ws_map.insert(key.clone(), src.clone());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            write_text_file_atomic(
                &path,
                &format!(
                    "{}\n",
                    serde_json::to_string_pretty(&store).unwrap_or_default()
                ),
                Some(0o600),
            )
            .map_err(|e| e.to_string())?;
            harden_private_file_sync(&path);
            Ok(())
        });
    }

    fn skill_scopes(cfg: &AgentConfig) -> Vec<SkillScopeDescriptor> {
        let builtin = cfg.built_in_dir.join("skills");
        let user_agents = cfg.user_agents_dir.join("skills");
        let global_cowork = cfg.user_cowork_dir.join("skills");
        let ws_claude = cfg.working_directory.join(".claude/skills");
        let ws_agents = cfg.workspace_agents_dir.join("skills");
        let ws_cowork = cfg.project_cowork_dir.join("skills");

        vec![
            SkillScopeDescriptor {
                scope: "built-in".to_owned(),
                skills_dir: builtin.to_string_lossy().into_owned(),
                disabled_skills_dir: None,
                writable: false,
                readable: builtin.is_dir(),
            },
            SkillScopeDescriptor {
                scope: "global".to_owned(),
                skills_dir: global_cowork.to_string_lossy().into_owned(),
                disabled_skills_dir: Some(
                    cfg.user_cowork_dir
                        .join("disabled-skills")
                        .to_string_lossy()
                        .into_owned(),
                ),
                writable: true,
                readable: true,
            },
            SkillScopeDescriptor {
                scope: "user".to_owned(),
                skills_dir: user_agents.to_string_lossy().into_owned(),
                disabled_skills_dir: Some(
                    cfg.user_agents_dir
                        .join("disabled-skills")
                        .to_string_lossy()
                        .into_owned(),
                ),
                writable: true,
                readable: user_agents.is_dir(),
            },
            SkillScopeDescriptor {
                scope: "project".to_owned(),
                skills_dir: ws_cowork.to_string_lossy().into_owned(),
                disabled_skills_dir: Some(
                    cfg.project_cowork_dir
                        .join("disabled-skills")
                        .to_string_lossy()
                        .into_owned(),
                ),
                writable: true,
                readable: true,
            },
            SkillScopeDescriptor {
                scope: "project".to_owned(),
                skills_dir: ws_agents.to_string_lossy().into_owned(),
                disabled_skills_dir: Some(
                    cfg.workspace_agents_dir
                        .join("disabled-skills")
                        .to_string_lossy()
                        .into_owned(),
                ),
                writable: true,
                readable: ws_agents.is_dir(),
            },
            SkillScopeDescriptor {
                scope: "project".to_owned(),
                skills_dir: ws_claude.to_string_lossy().into_owned(),
                disabled_skills_dir: Some(
                    cfg.working_directory
                        .join(".claude/disabled-skills")
                        .to_string_lossy()
                        .into_owned(),
                ),
                writable: true,
                readable: ws_claude.is_dir(),
            },
        ]
    }

    pub fn list_effective_skills(&self, cfg: &AgentConfig) -> Vec<SkillEntryWire> {
        let map = discover_skills_for_config(cfg);
        let (plugin_roots, _) = discover_installed_plugin_roots(cfg);
        map.into_values()
            .map(|s| {
                let plugin_owner = s.plugin_id.as_ref().and_then(|pid| {
                    plugin_roots
                        .iter()
                        .find(|r| &r.id == pid)
                        .map(|r| SkillPluginOwnerWire {
                            plugin_id: r.id.clone(),
                            name: r.name.clone(),
                            display_name: r.name.clone(),
                            scope: r.scope.as_str().to_owned(),
                            discovery_kind: r.discovery_kind.to_owned(),
                            root_dir: r.root_dir.to_string_lossy().into_owned(),
                        })
                });
                SkillEntryWire {
                    name: s.name,
                    path: s.skill_md_path.to_string_lossy().into_owned(),
                    source: s.scope.as_str().to_owned(),
                    enabled: s.enabled,
                    triggers: s.triggers,
                    description: s.description,
                    interface: s.interface,
                    plugin: plugin_owner,
                }
            })
            .collect()
    }

    pub fn read_skill_content(
        &self,
        cfg: &AgentConfig,
        skill_name: &str,
    ) -> Result<(SkillEntryWire, String), String> {
        let list = self.list_effective_skills(cfg);
        let entry = list
            .into_iter()
            .find(|s| s.name == skill_name)
            .ok_or_else(|| format!("Skill '{skill_name}' not found."))?;
        // Re-read under discovery's confinement (no-follow `SKILL.md` inside its skill dir).
        let skill_dir = Path::new(&entry.path)
            .parent()
            .ok_or_else(|| format!("Failed reading skill '{}': invalid path", entry.name))?;
        let raw = read_skill_md_confined(skill_dir, skill_scope_from_wire(&entry.source))
            .map_err(|e| format!("Failed reading skill '{}': {e}", entry.name))?;
        Ok((entry, raw))
    }

    pub fn read_skill_installation(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
    ) -> (Option<SkillInstallationEntry>, Option<String>) {
        let installations = self.collect_skill_installations(cfg);
        let Some(entry) = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
        else {
            return (None, None);
        };
        let content = entry
            .skill_path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .and_then(|dir| read_skill_md_confined(dir, skill_scope_from_wire(&entry.scope)).ok());
        (Some(entry), content)
    }

    pub fn collect_skill_installations(&self, cfg: &AgentConfig) -> Vec<SkillInstallationEntry> {
        let mut entries: Vec<SkillInstallationEntry> = Vec::new();

        let standalone_layers: Vec<(SkillScope, PathBuf, Option<PathBuf>, bool)> = vec![
            (
                SkillScope::Bundled,
                cfg.built_in_dir.join("skills"),
                None,
                false,
            ),
            (
                SkillScope::User,
                cfg.user_agents_dir.join("skills"),
                Some(cfg.user_agents_dir.join("disabled-skills")),
                true,
            ),
            (
                SkillScope::Global,
                cfg.user_cowork_dir.join("skills"),
                Some(cfg.user_cowork_dir.join("disabled-skills")),
                true,
            ),
        ];

        for (scope, active_dir, disabled_dir, writable) in standalone_layers {
            self.scan_standalone_skill_dir(cfg, scope, &active_dir, true, writable, &mut entries);
            if let Some(dis) = disabled_dir {
                self.scan_standalone_skill_dir(cfg, scope, &dis, false, writable, &mut entries);
            }
        }

        // Entries that a built-in skill replaces, with its name
        let mut replaced: BTreeMap<usize, &'static str> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.scope != SkillScope::Bundled.as_str())
            .filter_map(|(i, e)| {
                let dir = Path::new(&e.root_dir);
                Some((i, global_skill_replacement(cfg, dir, &e.name)?))
            })
            .collect();

        // User plugins then workspace plugins
        self.scan_plugin_skill_installations(cfg, PluginScope::User, &mut entries, &mut replaced);
        self.scan_plugin_skill_installations(
            cfg,
            PluginScope::Workspace,
            &mut entries,
            &mut replaced,
        );

        // Workspace standalone layers
        for (active_dir, disabled_dir) in [
            (
                cfg.working_directory.join(".claude/skills"),
                cfg.working_directory.join(".claude/disabled-skills"),
            ),
            (
                cfg.workspace_agents_dir.join("skills"),
                cfg.workspace_agents_dir.join("disabled-skills"),
            ),
            (
                cfg.project_cowork_dir.join("skills"),
                cfg.project_cowork_dir.join("disabled-skills"),
            ),
        ] {
            self.scan_standalone_skill_dir(
                cfg,
                SkillScope::Project,
                &active_dir,
                true,
                true,
                &mut entries,
            );
            self.scan_standalone_skill_dir(
                cfg,
                SkillScope::Project,
                &disabled_dir,
                false,
                true,
                &mut entries,
            );
        }

        // Last enabled valid entry per skill name wins!
        let mut winner_by_name: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, item) in entries.iter().enumerate() {
            if item.enabled && item.state != "invalid" && !replaced.contains_key(&idx) {
                winner_by_name.insert(item.name.clone(), idx);
            }
        }

        let winner_meta: BTreeMap<String, (String, String)> = winner_by_name
            .iter()
            .map(|(k, &idx)| {
                (
                    k.clone(),
                    (
                        entries[idx].installation_id.clone(),
                        entries[idx].scope.clone(),
                    ),
                )
            })
            .collect();

        for (idx, item) in entries.iter_mut().enumerate() {
            if item.state == "invalid" {
                item.effective = false;
                continue;
            }
            if !item.enabled {
                item.state = "disabled".to_owned();
                item.effective = false;
                continue;
            }
            if let Some(built_in) = replaced.get(&idx) {
                item.state = "shadowed".to_owned();
                item.effective = false;
                item.shadowed_by_installation_id = Some(format!("built-in:{built_in}"));
                item.shadowed_by_scope = Some(SkillScope::Bundled.as_str().to_owned());
                continue;
            }
            if winner_by_name.get(&item.name).copied() == Some(idx) {
                item.state = "effective".to_owned();
                item.effective = true;
            } else {
                item.state = "shadowed".to_owned();
                item.effective = false;
                if let Some((wid, wscope)) = winner_meta.get(&item.name) {
                    item.shadowed_by_installation_id = Some(wid.clone());
                    item.shadowed_by_scope = Some(wscope.clone());
                }
            }
        }

        entries
    }

    fn scan_standalone_skill_dir(
        &self,
        cfg: &AgentConfig,
        scope: SkillScope,
        dir: &Path,
        enabled: bool,
        writable: bool,
        out: &mut Vec<SkillInstallationEntry>,
    ) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut subdirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                !name.starts_with('.') && p.is_dir()
            })
            .collect();
        subdirs.sort();

        let scope_str = scope.as_str().to_owned();
        let strict = scope != SkillScope::Bundled;

        for skill_dir in subdirs {
            let dir_name = skill_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if scope == SkillScope::Bundled {
                if dir_name == "task" && !cfg.tasks_enabled {
                    continue;
                }
                if dir_name == "memories" && !cfg.enable_memory {
                    continue;
                }
                if dir_name == "workflow" && !cfg.workflows_enabled {
                    continue;
                }
            }

            // A workspace skill directory linked outside its scope root is not a skill of this
            // scope (TS listed only real `Dirent` directories); user-owned scopes may link one.
            let Ok(skill_canon) = resolve_scoped_skill_dir(&skill_dir, scope) else {
                continue;
            };
            let skill_md = skill_dir.join("SKILL.md");
            let manifest_file = skill_dir.join(".cowork-skill.json");
            let manifest =
                read_confined_text_file(&skill_canon, &skill_canon.join(".cowork-skill.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<SkillInstallManifest>(&s).ok());

            let installation_id = manifest
                .as_ref()
                .map(|m| m.installation_id.clone())
                .unwrap_or_else(|| {
                    if scope == SkillScope::Bundled {
                        format!("built-in:{dir_name}")
                    } else {
                        unmanaged_skill_installation_id(&scope_str, &skill_dir)
                    }
                });
            let origin = manifest
                .as_ref()
                .and_then(|m| m.origin.clone())
                .unwrap_or_else(|| SkillOriginMetadata {
                    kind: if scope == SkillScope::Bundled {
                        "bootstrap".to_owned()
                    } else {
                        "manual".to_owned()
                    },
                    url: None,
                    repo: None,
                    git_ref: None,
                    subdir: None,
                    source_path: Some(skill_dir.to_string_lossy().into_owned()),
                    source_hash: None,
                    commit_sha: None,
                });
            let installed_hash = origin.source_hash.clone();
            let root_dir_str = skill_dir.to_string_lossy().into_owned();
            let skill_md_str = skill_md.to_string_lossy().into_owned();
            let manifest_path_opt = manifest
                .is_some()
                .then(|| manifest_file.to_string_lossy().into_owned());

            // A symlinked or otherwise non-regular `SKILL.md` is reported as unreadable below.
            if !matches!(fs::symlink_metadata(&skill_md), Ok(m) if !m.is_dir()) {
                out.push(SkillInstallationEntry {
                    installation_id,
                    name: dir_name,
                    description: String::new(),
                    scope: scope_str.clone(),
                    enabled,
                    writable,
                    managed: manifest.is_some(),
                    effective: false,
                    state: "invalid".to_owned(),
                    root_dir: root_dir_str.clone(),
                    skill_path: None,
                    manifest_path: manifest_path_opt,
                    path: root_dir_str,
                    triggers: Vec::new(),
                    description_source: "unknown".to_owned(),
                    interface: None,
                    diagnostics: vec![SkillInstallationDiagnostic {
                        code: "missing_skill_md".to_owned(),
                        severity: "error".to_owned(),
                        message: "Skill directory is missing SKILL.md.".to_owned(),
                    }],
                    origin: Some(origin),
                    installed_at: manifest.as_ref().map(|m| m.installed_at.clone()),
                    updated_at: manifest.as_ref().map(|m| m.updated_at.clone()),
                    manifest,
                    shadowed_by_installation_id: None,
                    shadowed_by_scope: None,
                    plugin: None,
                    installed_source_hash: installed_hash,
                    latest_source_hash: None,
                    update_available: Some(false),
                    update_check_reason: None,
                });
                continue;
            }

            let raw = match read_skill_md_confined(&skill_dir, scope) {
                Ok(s) => s,
                Err(e) => {
                    out.push(SkillInstallationEntry {
                        installation_id,
                        name: dir_name,
                        description: String::new(),
                        scope: scope_str.clone(),
                        enabled,
                        writable,
                        managed: manifest.is_some(),
                        effective: false,
                        state: "invalid".to_owned(),
                        root_dir: root_dir_str,
                        skill_path: Some(skill_md_str.clone()),
                        manifest_path: manifest_path_opt,
                        path: skill_md_str,
                        triggers: Vec::new(),
                        description_source: "unknown".to_owned(),
                        interface: None,
                        diagnostics: vec![SkillInstallationDiagnostic {
                            code: "read_error".to_owned(),
                            severity: "error".to_owned(),
                            message: e.to_string(),
                        }],
                        origin: Some(origin),
                        installed_at: manifest.as_ref().map(|m| m.installed_at.clone()),
                        updated_at: manifest.as_ref().map(|m| m.updated_at.clone()),
                        manifest,
                        shadowed_by_installation_id: None,
                        shadowed_by_scope: None,
                        plugin: None,
                        installed_source_hash: installed_hash,
                        latest_source_hash: None,
                        update_available: Some(false),
                        update_check_reason: None,
                    });
                    continue;
                }
            };

            match parse_and_validate_skill_md(&skill_dir, &skill_md, &raw, scope, strict) {
                Ok(parsed) => {
                    out.push(SkillInstallationEntry {
                        installation_id,
                        name: parsed.name,
                        description: parsed.description,
                        scope: scope_str.clone(),
                        enabled,
                        writable,
                        managed: manifest.is_some(),
                        effective: false,
                        state: if enabled {
                            "effective".to_owned()
                        } else {
                            "disabled".to_owned()
                        },
                        root_dir: root_dir_str,
                        skill_path: Some(skill_md_str.clone()),
                        manifest_path: manifest_path_opt,
                        path: skill_md_str,
                        triggers: parsed.triggers,
                        description_source: "frontmatter".to_owned(),
                        interface: parsed.interface,
                        diagnostics: Vec::new(),
                        origin: Some(origin),
                        installed_at: manifest.as_ref().map(|m| m.installed_at.clone()),
                        updated_at: manifest.as_ref().map(|m| m.updated_at.clone()),
                        manifest,
                        shadowed_by_installation_id: None,
                        shadowed_by_scope: None,
                        plugin: None,
                        installed_source_hash: installed_hash,
                        latest_source_hash: None,
                        update_available: Some(false),
                        update_check_reason: None,
                    });
                }
                Err(msg) => {
                    out.push(SkillInstallationEntry {
                        installation_id,
                        name: dir_name,
                        description: String::new(),
                        scope: scope_str.clone(),
                        enabled,
                        writable,
                        managed: manifest.is_some(),
                        effective: false,
                        state: "invalid".to_owned(),
                        root_dir: root_dir_str,
                        skill_path: Some(skill_md_str.clone()),
                        manifest_path: manifest_path_opt,
                        path: skill_md_str,
                        triggers: Vec::new(),
                        description_source: "unknown".to_owned(),
                        interface: None,
                        diagnostics: vec![SkillInstallationDiagnostic {
                            code: "invalid_frontmatter".to_owned(),
                            severity: "error".to_owned(),
                            message: msg,
                        }],
                        origin: Some(origin),
                        installed_at: manifest.as_ref().map(|m| m.installed_at.clone()),
                        updated_at: manifest.as_ref().map(|m| m.updated_at.clone()),
                        manifest,
                        shadowed_by_installation_id: None,
                        shadowed_by_scope: None,
                        plugin: None,
                        installed_source_hash: installed_hash,
                        latest_source_hash: None,
                        update_available: Some(false),
                        update_check_reason: None,
                    });
                }
            }
        }
    }

    fn scan_plugin_skill_installations(
        &self,
        cfg: &AgentConfig,
        plugin_scope: PluginScope,
        out: &mut Vec<SkillInstallationEntry>,
        replaced: &mut BTreeMap<usize, &'static str>,
    ) {
        let (plugins, _) = discover_installed_plugin_roots(cfg);
        let overrides = read_plugin_overrides(cfg, plugin_scope);
        let (skill_scope, scope_label) = match plugin_scope {
            PluginScope::Workspace => (SkillScope::Project, "project"),
            PluginScope::User => (SkillScope::User, "user"),
        };
        for plugin in plugins.into_iter().filter(|p| p.scope == plugin_scope) {
            let dirs = list_plugin_skill_dirs(&plugin.skills_dirs);
            let owner = SkillPluginOwnerWire {
                plugin_id: plugin.id.clone(),
                name: plugin.name.clone(),
                display_name: plugin.name.clone(),
                scope: plugin.scope.as_str().to_owned(),
                discovery_kind: plugin.discovery_kind.to_owned(),
                root_dir: plugin.root_dir.to_string_lossy().into_owned(),
            };
            for sdir in dirs {
                let skill_md = sdir.join("SKILL.md");
                let Ok(raw) = read_skill_md_confined(&sdir, skill_scope) else {
                    continue;
                };
                let Ok(parsed) =
                    parse_and_validate_skill_md(&sdir, &skill_md, &raw, skill_scope, true)
                else {
                    continue;
                };
                let qualified_name = format!("{}:{}", plugin.name, parsed.name);
                let ov_key = plugin_skill_override_key(&plugin.id, &parsed.name);
                let skill_enabled = plugin.enabled
                    && overrides
                        .skills
                        .get(&ov_key)
                        .or_else(|| overrides.skills.get(&qualified_name))
                        .map(|o| o.enabled)
                        .unwrap_or(true);
                if let Some(built_in) =
                    plugin_skill_replacement(cfg, &plugin, &overrides, &parsed.name)
                {
                    replaced.insert(out.len(), built_in);
                }
                let skill_md_str = skill_md.to_string_lossy().into_owned();
                out.push(SkillInstallationEntry {
                    installation_id: format!(
                        "plugin:{}:{}:{}",
                        plugin.scope.as_str(),
                        plugin.id,
                        parsed.name
                    ),
                    name: qualified_name,
                    description: parsed.description,
                    scope: scope_label.to_owned(),
                    enabled: skill_enabled,
                    writable: false,
                    managed: false,
                    effective: false,
                    state: if skill_enabled {
                        "effective".to_owned()
                    } else {
                        "disabled".to_owned()
                    },
                    root_dir: sdir.to_string_lossy().into_owned(),
                    skill_path: Some(skill_md_str.clone()),
                    manifest_path: None,
                    path: skill_md_str,
                    triggers: parsed.triggers,
                    description_source: "frontmatter".to_owned(),
                    interface: parsed.interface,
                    diagnostics: Vec::new(),
                    origin: Some(SkillOriginMetadata {
                        kind: "local".to_owned(),
                        url: None,
                        repo: None,
                        git_ref: None,
                        subdir: None,
                        source_path: Some(plugin.root_dir.to_string_lossy().into_owned()),
                        source_hash: None,
                        commit_sha: None,
                    }),
                    manifest: None,
                    shadowed_by_installation_id: None,
                    shadowed_by_scope: None,
                    installed_at: None,
                    updated_at: None,
                    plugin: Some(owner.clone()),
                    installed_source_hash: None,
                    latest_source_hash: None,
                    update_available: Some(false),
                    update_check_reason: None,
                });
            }
        }
    }

    pub async fn read_skills_catalog(
        &self,
        cfg: &AgentConfig,
        _force_refresh: bool,
    ) -> Result<SkillCatalogSnapshot, String> {
        let (snap, _partial) = self.read_skills_catalog_with_meta(cfg).await?;
        Ok(snap)
    }

    pub async fn read_skills_catalog_with_meta(
        &self,
        cfg: &AgentConfig,
    ) -> Result<(SkillCatalogSnapshot, bool), String> {
        let mut installations = self.collect_skill_installations(cfg);
        let (_mps, _mp_plugs, available_skills, _warnings, partial) =
            self.load_all_marketplaces(cfg).await;

        for avail in &available_skills {
            for inst in &mut installations {
                if inst.name == avail.name
                    && let (Some(remote_h), Some(local_h)) =
                        (&avail.marketplace.source_hash, &inst.installed_source_hash)
                {
                    inst.latest_source_hash = Some(remote_h.clone());
                    inst.update_available = Some(remote_h != local_h);
                }
            }
        }

        let installed_names: BTreeSet<String> =
            installations.iter().map(|i| i.name.clone()).collect();
        let filtered_available: Vec<MarketplaceSkillCatalogEntry> = available_skills
            .into_iter()
            .filter(|a| !installed_names.contains(&a.name))
            .collect();

        let effective_skills: Vec<SkillInstallationEntry> = installations
            .iter()
            .filter(|i| i.effective)
            .cloned()
            .collect();

        Ok((
            SkillCatalogSnapshot {
                scopes: Self::skill_scopes(cfg),
                effective_skills,
                installations,
                available_skills: filtered_available,
            },
            partial,
        ))
    }

    pub async fn preview_skill_install(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
    ) -> Result<SkillInstallPreview, String> {
        validate_skill_target_scope(target_scope)?;
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source(source, &cfg.working_directory, &homedir, &self.env).await?;
        let discovered = discover_skill_candidates_in_tree(&mat.root_dir)?;
        if discovered.is_empty() {
            return Err(format!("No valid SKILL.md found in source '{source}'."));
        }
        let existing = self.collect_skill_installations(cfg);
        let mut candidates = Vec::new();
        for (rel_subdir, _skill_dir, parsed) in discovered {
            let conflict = existing
                .iter()
                .find(|i| i.scope == target_scope && i.name == parsed.name);
            let shadowed: Vec<String> = existing
                .iter()
                .filter(|i| i.name == parsed.name && i.scope != target_scope)
                .map(|i| i.installation_id.clone())
                .collect();
            let would_be_effective = target_scope == "project"
                || !existing
                    .iter()
                    .any(|i| i.scope == "project" && i.enabled && i.name == parsed.name);
            candidates.push(SkillInstallPreviewCandidate {
                name: parsed.name,
                description: parsed.description,
                relative_root_path: rel_subdir.unwrap_or_else(|| ".".to_owned()),
                conflicts_with_installation_id: conflict.map(|c| c.installation_id.clone()),
                conflicts_with_scope: conflict.map(|c| c.scope.clone()),
                would_be_effective,
                shadowed_installation_ids: shadowed,
                diagnostics: Vec::new(),
            });
        }
        Ok(SkillInstallPreview {
            source: mat.descriptor,
            target_scope: target_scope.to_owned(),
            candidates,
            warnings: Vec::new(),
        })
    }

    pub async fn install_skill(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
    ) -> Result<SkillCatalogSnapshot, String> {
        self.install_skill_with_selection(cfg, source, target_scope, None, true)
            .await
    }

    pub async fn install_skill_with_selection(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
        selected_names: Option<&[String]>,
        overwrite: bool,
    ) -> Result<SkillCatalogSnapshot, String> {
        validate_skill_target_scope(target_scope)?;
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source(source, &cfg.working_directory, &homedir, &self.env).await?;
        let candidates = discover_skill_candidates_in_tree(&mat.root_dir)?;
        if candidates.is_empty() {
            return Err(format!("No valid SKILL.md found in source '{source}'."));
        }

        let target_base = match target_scope {
            "global" => cfg.user_cowork_dir.join("skills"),
            "project" => cfg.project_cowork_dir.join("skills"),
            other => return Err(format!("Unsupported skill install scope: {other}")),
        };

        let mut trusted_local_origins: Vec<(String, String)> = Vec::new();
        self.run_locked(cfg, "skills-install", || {
            fs::create_dir_all(&target_base).map_err(|e| e.to_string())?;
            for (rel_subdir, cand_dir, parsed) in &candidates {
                if let Some(sel) = selected_names
                    && !sel.is_empty()
                    && !sel.iter().any(|n| n == &parsed.name)
                {
                    continue;
                }
                let final_dir = confined_install_path(&target_base, &parsed.name)?;
                if final_dir.exists() && !overwrite {
                    return Err(format!(
                        "Skill '{}' is already installed in {} scope.",
                        parsed.name, target_scope
                    ));
                }
                let src_hash = compute_source_root_hash(cand_dir)?;
                let staging = confined_install_path(
                    &target_base,
                    &format!(".incoming-{}-{}", parsed.name, Uuid::new_v4()),
                )?;
                let mut staging_guard = StagingDirGuard::new(staging.clone());
                copy_dir_confined(cand_dir, &staging)?;

                let now = Utc::now().to_rfc3339();
                let mut origin = mat.origin.clone();
                if let Some(sub) = rel_subdir {
                    origin.subdir = Some(match origin.subdir {
                        Some(prefix) => format!("{prefix}/{sub}"),
                        None => sub.clone(),
                    });
                }
                origin.source_hash = Some(src_hash);
                let local_origin = (target_scope == "project")
                    .then(|| origin.source_path.clone())
                    .flatten();

                let existing_id = read_extension_text_bounded(
                    &final_dir.join(".cowork-skill.json"),
                    MAX_PLUGIN_INSTALL_MANIFEST_BYTES,
                )
                .ok()
                .and_then(|s| serde_json::from_str::<SkillInstallManifest>(&s).ok())
                .map(|m| m.installation_id);

                let manifest = SkillInstallManifest {
                    version: 1,
                    installation_id: existing_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
                    installed_at: now.clone(),
                    updated_at: now,
                    origin: Some(origin),
                };
                let manifest_path = staging.join(".cowork-skill.json");
                write_text_file_atomic(
                    &manifest_path,
                    &format!(
                        "{}\n",
                        serde_json::to_string_pretty(&manifest).unwrap_or_default()
                    ),
                    Some(0o600),
                )
                .map_err(|e| e.to_string())?;
                harden_private_file_sync(&manifest_path);

                if final_dir.exists() {
                    fs::remove_dir_all(&final_dir).map_err(|e| e.to_string())?;
                }
                fs::rename(&staging, &final_dir).map_err(|e| e.to_string())?;
                staging_guard.disarm();
                if let Some(src) = local_origin {
                    trusted_local_origins.push((
                        workspace_skill_origin_key(
                            target_scope,
                            &parsed.name,
                            &manifest.installation_id,
                        ),
                        src,
                    ));
                }
            }
            Ok(())
        })?;
        self.record_trusted_workspace_local_origins(cfg, &trusted_local_origins);

        self.read_skills_catalog(cfg, false).await
    }

    pub fn set_skill_installation_enabled(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
        enabled: bool,
    ) -> Result<(), String> {
        if let Some(rest) = installation_id.strip_prefix("plugin:") {
            let parts: Vec<&str> = rest.splitn(3, ':').collect();
            if parts.len() != 3 {
                return Err(format!(
                    "Invalid plugin skill installationId: {installation_id}"
                ));
            }
            let (scope_str, plugin_id, raw_name) = (parts[0], parts[1], parts[2]);
            let plugin_scope = PluginScope::parse(scope_str)
                .ok_or_else(|| format!("Invalid plugin scope '{scope_str}'"))?;
            let key = plugin_skill_override_key(plugin_id, raw_name);
            mutate_plugin_overrides(cfg, plugin_scope, |ov| {
                ov.skills.insert(key, PluginEnableOverride { enabled });
            })?;
            return Ok(());
        }

        let installations = self.collect_skill_installations(cfg);
        let entry = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
            .ok_or_else(|| format!("Skill installation '{installation_id}' not found."))?;
        if !entry.writable {
            return Err(format!(
                "Skill '{}' in scope '{}' is read-only.",
                entry.name, entry.scope
            ));
        }
        if entry.enabled == enabled {
            return Ok(());
        }

        let cur_dir = PathBuf::from(&entry.root_dir);
        let parent = cur_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| "Invalid skill directory hierarchy".to_owned())?;
        let target_parent = if enabled {
            parent.join("skills")
        } else {
            parent.join("disabled-skills")
        };
        let dir_name = cur_dir
            .file_name()
            .ok_or_else(|| "Missing skill folder name".to_owned())?
            .to_os_string();
        let dst = target_parent.join(dir_name);

        self.run_locked(cfg, "skills-toggle", || {
            fs::create_dir_all(&target_parent).map_err(|e| e.to_string())?;
            if dst.exists() {
                return Err(format!("Destination '{}' already exists.", dst.display()));
            }
            fs::rename(&cur_dir, &dst).map_err(|e| e.to_string())
        })
    }

    pub fn enable_skill_by_name(&self, cfg: &AgentConfig, name: &str) -> Result<(), String> {
        let installations = self.collect_skill_installations(cfg);
        let candidate = installations
            .iter()
            .rev()
            .find(|i| {
                i.name == name
                    && !i.enabled
                    && (i.writable || i.installation_id.starts_with("plugin:"))
            })
            .or_else(|| installations.iter().rev().find(|i| i.name == name))
            .ok_or_else(|| format!("Skill '{name}' not found."))?;
        self.set_skill_installation_enabled(cfg, &candidate.installation_id, true)
    }

    pub fn disable_skill_by_name(&self, cfg: &AgentConfig, name: &str) -> Result<(), String> {
        let installations = self.collect_skill_installations(cfg);
        let candidate = installations
            .iter()
            .rev()
            .find(|i| {
                i.name == name
                    && i.enabled
                    && (i.writable || i.installation_id.starts_with("plugin:"))
            })
            .or_else(|| installations.iter().rev().find(|i| i.name == name))
            .ok_or_else(|| format!("Skill '{name}' not found."))?;
        self.set_skill_installation_enabled(cfg, &candidate.installation_id, false)
    }

    pub fn delete_skill_by_name(&self, cfg: &AgentConfig, name: &str) -> Result<(), String> {
        let installations = self.collect_skill_installations(cfg);
        let candidate = installations
            .iter()
            .rev()
            .find(|i| i.name == name && i.writable)
            .ok_or_else(|| format!("Writable skill '{name}' not found."))?;
        self.delete_skill_installation(cfg, &candidate.installation_id)
    }

    pub fn delete_skill_installation(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
    ) -> Result<(), String> {
        let installations = self.collect_skill_installations(cfg);
        let entry = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
            .ok_or_else(|| format!("Skill installation '{installation_id}' not found."))?;
        if !entry.writable || entry.scope == "built-in" {
            return Err(format!("Skill '{}' cannot be deleted.", entry.name));
        }
        self.run_locked(cfg, "skills-delete", || {
            fs::remove_dir_all(&entry.root_dir)
                .map_err(|e| format!("Failed deleting skill '{}': {e}", entry.name))
        })
    }

    pub fn copy_skill_installation(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
        target_scope: &str,
        overwrite: bool,
    ) -> Result<(), String> {
        validate_skill_target_scope(target_scope)?;
        let installations = self.collect_skill_installations(cfg);
        let entry = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
            .ok_or_else(|| format!("Skill installation '{installation_id}' not found."))?;
        // TS `copySkillInstallationToScope`: a same-scope copy would delete the source before
        // copying it, so it is rejected up front.
        let same_scope_error = || {
            format!(
                "Cannot copy \"{}\" into the {target_scope} scope because it already lives there; that would delete the source before copying.",
                entry.name
            )
        };
        if entry.scope == target_scope {
            return Err(same_scope_error());
        }
        let target_base = match target_scope {
            "global" => cfg.user_cowork_dir.join("skills"),
            "project" => cfg.project_cowork_dir.join("skills"),
            other => return Err(format!("Unsupported targetScope: {other}")),
        };
        fs::create_dir_all(&target_base).map_err(|e| e.to_string())?;
        let dst = confined_install_path(&target_base, &entry.name)?;
        let src_dir = PathBuf::from(&entry.root_dir);
        // Scopes can still alias on disk (symlinked skill roots), so also compare the resolved
        // directories: replacing `dst` must never remove (part of) the source being copied.
        let canonical_src = fs::canonicalize(&src_dir)
            .map_err(|e| format!("failed to canonicalize {}: {e}", src_dir.display()))?;
        let canonical_dst = fs::canonicalize(&target_base)
            .map_err(|e| format!("Invalid install root: {e}"))?
            .join(&entry.name);
        let canonical_dst = fs::canonicalize(&canonical_dst).unwrap_or(canonical_dst);
        if canonical_src == canonical_dst {
            return Err(same_scope_error());
        }
        if canonical_src.starts_with(&canonical_dst) || canonical_dst.starts_with(&canonical_src) {
            return Err(format!(
                "Cannot copy \"{}\" into the {target_scope} scope because the source and destination directories overlap.",
                entry.name
            ));
        }
        if dst.exists() && !overwrite {
            return Err(format!(
                "Skill '{}' already exists in {target_scope} scope.",
                entry.name
            ));
        }
        let hash = compute_source_root_hash(&src_dir)?;
        let now = Utc::now().to_rfc3339();
        let manifest = SkillInstallManifest {
            version: 1,
            installation_id: Uuid::new_v4().to_string(),
            installed_at: now.clone(),
            updated_at: now,
            origin: Some(SkillOriginMetadata {
                kind: "local".to_owned(),
                url: None,
                repo: None,
                git_ref: None,
                subdir: None,
                source_path: Some(src_dir.to_string_lossy().into_owned()),
                source_hash: Some(hash),
                commit_sha: None,
            }),
        };
        let local_origin = (target_scope == "project").then(|| {
            (
                workspace_skill_origin_key(target_scope, &entry.name, &manifest.installation_id),
                src_dir.to_string_lossy().into_owned(),
            )
        });
        self.run_locked(cfg, "skills-copy", || {
            stage_and_swap_skill_root(&src_dir, &target_base, &entry.name, &manifest)
        })?;
        if let Some(record) = local_origin {
            self.record_trusted_workspace_local_origins(cfg, &[record]);
        }
        Ok(())
    }

    pub async fn check_skill_installation_update(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
    ) -> Result<SkillUpdateCheckResult, String> {
        let installations = self.collect_skill_installations(cfg);
        let entry = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
            .ok_or_else(|| format!("Skill installation '{installation_id}' not found."))?;
        if !entry.managed {
            return Ok(SkillUpdateCheckResult {
                installation_id: installation_id.to_owned(),
                can_update: false,
                reason: Some("Unmanaged skill installations cannot check for updates.".to_owned()),
                preview: None,
                installed_source_hash: entry.installed_source_hash,
                latest_source_hash: None,
            });
        }
        let current_hash = compute_source_root_hash(Path::new(&entry.root_dir))
            .ok()
            .or(entry.installed_source_hash.clone());
        let origin = entry
            .origin
            .as_ref()
            .ok_or_else(|| NO_SKILL_UPDATE_SOURCE_MSG.to_owned())?;
        let (remote_src, allow_local) = resolve_skill_update_origin_source(cfg, &entry, origin)?;
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source_with_policy(
            &remote_src,
            &cfg.working_directory,
            &homedir,
            &self.env,
            allow_local,
        )
        .await?;
        let remote_hash = compute_source_root_hash(&mat.root_dir)?;
        let can_update = current_hash.as_deref() != Some(remote_hash.as_str());
        Ok(SkillUpdateCheckResult {
            installation_id: installation_id.to_owned(),
            can_update,
            reason: (!can_update).then(|| "Already up to date.".to_owned()),
            preview: None,
            installed_source_hash: current_hash,
            latest_source_hash: Some(remote_hash),
        })
    }

    /// TS `updateSkillInstallation`: re-materializes the recorded source and replaces the
    /// installation **in place**: same directory (so a disabled installation stays under
    /// `disabled-skills/`), same installation id and `installedAt`, refreshed origin/source hash.
    pub async fn update_skill_installation(
        &self,
        cfg: &AgentConfig,
        installation_id: &str,
    ) -> Result<SkillCatalogSnapshot, String> {
        let installations = self.collect_skill_installations(cfg);
        let entry = installations
            .into_iter()
            .find(|i| i.installation_id == installation_id)
            .ok_or_else(|| format!("Skill installation '{installation_id}' not found."))?;
        if entry.plugin.is_some() || entry.installation_id.starts_with("plugin:") {
            return Err(
                "Plugin-owned skills are read-only and cannot be updated in phase 1.".to_owned(),
            );
        }
        if !entry.writable || entry.scope == SkillScope::Bundled.as_str() {
            return Err("This installation is read-only and cannot be updated directly".to_owned());
        }
        // Unmanaged installations only carry a synthesized `manual` origin pointing at
        // themselves, which TS `installSourceFromOrigin` does not treat as an update source.
        let origin = entry
            .origin
            .as_ref()
            .filter(|o| entry.managed && o.kind != "manual")
            .ok_or_else(|| "No update source is recorded for this installation".to_owned())?;
        let (remote_src, allow_local) = resolve_skill_update_origin_source(cfg, &entry, origin)
            .map_err(|err| {
                if err == NO_SKILL_UPDATE_SOURCE_MSG {
                    "No update source is recorded for this installation".to_owned()
                } else {
                    err
                }
            })?;

        let install_root = PathBuf::from(&entry.root_dir);
        let parent = install_root
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Invalid skill directory hierarchy".to_owned())?;
        let dir_name = install_root
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .ok_or_else(|| "Missing skill folder name".to_owned())?;
        let expected_parent = if entry.enabled {
            "skills"
        } else {
            "disabled-skills"
        };
        if parent.file_name().and_then(|n| n.to_str()) != Some(expected_parent) {
            return Err(format!(
                "Refusing to update skill '{}' outside a {expected_parent}/ directory.",
                entry.name
            ));
        }
        let dest_meta = fs::symlink_metadata(confined_install_path(&parent, &dir_name)?)
            .map_err(|e| format!("Failed reading skill '{}': {e}", entry.name))?;
        if !dest_meta.file_type().is_dir() {
            return Err(format!(
                "Refusing to update skill '{}' because its installation directory is not a real directory.",
                entry.name
            ));
        }
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source_with_policy(
            &remote_src,
            &cfg.working_directory,
            &homedir,
            &self.env,
            allow_local,
        )
        .await?;
        let candidates = discover_skill_candidates_in_tree(&mat.root_dir)?;
        let mut matching = candidates.iter().filter(|(_, _, p)| p.name == entry.name);
        let (rel_subdir, cand_dir, _) = match (matching.next(), matching.next()) {
            (Some(only), None) => only,
            (Some(_), Some(_)) => {
                return Err(format!(
                    "The update source contains more than one valid skill named \"{}\". Split the source or remove duplicates so each skill name is unique.",
                    entry.name
                ));
            }
            (None, _) => {
                return Err(format!(
                    "Recorded skill \"{}\" was not found in the update source.",
                    entry.name
                ));
            }
        };
        let src_hash = compute_source_root_hash(cand_dir)?;
        let mut origin = mat.origin.clone();
        if let Some(sub) = rel_subdir {
            origin.subdir = Some(match origin.subdir {
                Some(prefix) => format!("{prefix}/{sub}"),
                None => sub.clone(),
            });
        }
        origin.source_hash = Some(src_hash);
        let now = Utc::now().to_rfc3339();
        let manifest = SkillInstallManifest {
            version: 1,
            installation_id: entry.installation_id.clone(),
            installed_at: entry.installed_at.clone().unwrap_or_else(|| now.clone()),
            updated_at: now,
            origin: Some(origin),
        };

        self.run_locked(cfg, "skills-install", || {
            // Staged beside the installation: hidden `.incoming-*` siblings are skipped by both
            // the catalog scan and `copy_dir_confined`, so an overlapping source is safe.
            stage_and_swap_skill_root(cand_dir, &parent, &dir_name, &manifest)
        })?;
        drop(mat);

        self.read_skills_catalog(cfg, false).await
    }

    // =========================================================================
    // Plugins (`cowork/plugins/*`)
    // =========================================================================

    pub async fn read_plugins_catalog(
        &self,
        cfg: &AgentConfig,
        _force_refresh: bool,
    ) -> Result<PluginCatalogSnapshot, String> {
        let (snap, _partial) = self.read_plugins_catalog_with_meta(cfg).await?;
        Ok(snap)
    }

    pub async fn read_plugins_catalog_with_meta(
        &self,
        cfg: &AgentConfig,
    ) -> Result<(PluginCatalogSnapshot, bool), String> {
        let (mut plugins, mut warnings) = self.collect_installed_plugins(cfg);
        let (_mps, available_plugins, _avail_skills, mp_warnings, partial) =
            self.load_all_marketplaces(cfg).await;
        warnings.extend(mp_warnings);

        for avail in &available_plugins {
            for p in &mut plugins {
                if p.name == avail.name
                    && let (Some(rem), Some(cur)) =
                        (&avail.marketplace.source_hash, &p.installed_source_hash)
                {
                    let unused = p.mcp_servers.is_empty()
                        && !p.skills.is_empty()
                        && p.skills.iter().all(|skill| skill.replaced_by.is_some());
                    p.latest_source_hash = Some(rem.clone());
                    p.update_available = Some(rem != cur && !unused);
                    p.update_check_reason =
                        unused.then(|| "Cowork has these skills built in.".to_owned());
                }
            }
        }

        let installed_names: BTreeSet<String> = plugins.iter().map(|p| p.name.clone()).collect();
        let filtered_available: Vec<MarketplacePluginCatalogEntry> = available_plugins
            .into_iter()
            .filter(|a| !a.built_in && !installed_names.contains(&a.name))
            .collect();

        Ok((
            PluginCatalogSnapshot {
                plugins,
                available_plugins: filtered_available,
                warnings,
            },
            partial,
        ))
    }

    pub fn collect_installed_plugins(
        &self,
        cfg: &AgentConfig,
    ) -> (Vec<InstalledPluginCatalogEntry>, Vec<String>) {
        let (roots, warnings) = discover_installed_plugin_roots(cfg);
        let ws_overrides = read_plugin_overrides(cfg, PluginScope::Workspace);
        let user_overrides = read_plugin_overrides(cfg, PluginScope::User);
        let trusted_origins = roots
            .iter()
            .any(|r| r.scope == PluginScope::Workspace)
            .then(|| read_trusted_workspace_origins(cfg));

        let mut out = Vec::new();
        for root in roots {
            let overrides = match root.scope {
                PluginScope::Workspace => &ws_overrides,
                PluginScope::User => &user_overrides,
            };
            let manifest_json = read_plugin_manifest_json(&root.root_dir);
            let install_manifest = read_plugin_install_manifest(&root.root_dir);

            let interface_obj = manifest_json.get("interface").and_then(Value::as_object);
            let display_name = interface_obj
                .and_then(|i| i.get("displayName"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| root.name.clone());
            let category = interface_obj
                .and_then(|i| i.get("category"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let brand_color = interface_obj
                .and_then(|i| i.get("brandColor"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let composer_icon = interface_obj
                .and_then(|i| i.get("composerIcon").or_else(|| i.get("iconSmall")))
                .and_then(Value::as_str)
                .and_then(|rel| encode_plugin_icon(&root.root_dir, rel));
            let logo = interface_obj
                .and_then(|i| i.get("logo").or_else(|| i.get("iconLarge")))
                .and_then(Value::as_str)
                .and_then(|rel| encode_plugin_icon(&root.root_dir, rel));
            let default_prompt = match interface_obj.and_then(|i| i.get("defaultPrompt")) {
                Some(Value::String(s)) => Some(vec![s.clone()]),
                Some(Value::Array(arr)) => Some(
                    arr.iter()
                        .filter_map(Value::as_str)
                        .take(3)
                        .map(str::to_owned)
                        .collect(),
                ),
                _ => None,
            };

            let skills_dir = root
                .skills_dirs
                .first()
                .cloned()
                .unwrap_or_else(|| root.root_dir.join("skills"));
            let mcp_file = root.root_dir.join(&root.mcp_rel_path);
            let skills_summaries = build_plugin_skill_summaries(cfg, &root, overrides);
            let mcp_names = list_plugin_mcp_names(&mcp_file);

            let author_name = match manifest_json.get("author") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Object(o)) => o.get("name").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            };

            let install_source = install_manifest.as_ref().and_then(|m| match root.scope {
                PluginScope::User => reconstruct_origin_source(&m.source),
                PluginScope::Workspace => {
                    let key = workspace_plugin_origin_key(root.scope.as_str(), &root.name);
                    let allow_local = m.source.source_path.as_deref().is_some_and(|p| {
                        trusted_origins
                            .as_ref()
                            .is_some_and(|store| store.contains(cfg, &key, p))
                    });
                    reconstruct_origin_source_checked(&m.source, allow_local, true)
                }
            });

            out.push(InstalledPluginCatalogEntry {
                id: root.id,
                name: root.name,
                display_name: display_name.clone(),
                description: root.description,
                scope: root.scope.as_str().to_owned(),
                discovery_kind: root.discovery_kind.to_owned(),
                installed: true,
                enabled: root.enabled,
                root_dir: root.root_dir.to_string_lossy().into_owned(),
                manifest_path: root.manifest_path.to_string_lossy().into_owned(),
                skills_path: skills_dir.to_string_lossy().into_owned(),
                mcp_path: mcp_file
                    .is_file()
                    .then(|| mcp_file.to_string_lossy().into_owned()),
                version: root.version,
                author_name,
                homepage: manifest_json
                    .get("homepage")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                repository: manifest_json
                    .get("repository")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                license: manifest_json
                    .get("license")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                keywords: manifest_json
                    .get("keywords")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    }),
                interface: Some(PluginInterfaceWire {
                    display_name: Some(display_name),
                    short_description: interface_obj
                        .and_then(|i| i.get("shortDescription"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    long_description: interface_obj
                        .and_then(|i| i.get("longDescription"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    developer_name: interface_obj
                        .and_then(|i| i.get("developerName"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    category,
                    default_prompt,
                    brand_color,
                    composer_icon,
                    logo,
                }),
                marketplace: install_manifest
                    .as_ref()
                    .and_then(|m| m.marketplace.clone()),
                install_source,
                installed_source_hash: install_manifest
                    .as_ref()
                    .and_then(|m| m.source_hash.clone()),
                latest_source_hash: None,
                update_available: Some(false),
                update_check_reason: None,
                skills: skills_summaries,
                mcp_servers: mcp_names,
                apps: Vec::new(),
                warnings: Vec::new(),
            });
        }
        (out, warnings)
    }

    pub async fn read_plugin_detail(
        &self,
        cfg: &AgentConfig,
        plugin_id: &str,
        scope: Option<&str>,
    ) -> Result<Option<InstalledPluginCatalogEntry>, String> {
        let cat = self.read_plugins_catalog(cfg, false).await?;
        Ok(cat
            .plugins
            .into_iter()
            .find(|p| p.id == plugin_id && scope.is_none_or(|s| p.scope == s)))
    }

    pub async fn preview_plugin_install(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
    ) -> Result<PluginInstallPreview, String> {
        validate_plugin_target_scope(target_scope)?;
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source(source, &cfg.working_directory, &homedir, &self.env).await?;
        let found = discover_plugin_candidates_in_tree(&mat.root_dir)?;
        if found.is_empty() {
            return Err(format!("No valid plugin manifest found in '{source}'."));
        }
        let (installed, _) = self.collect_installed_plugins(cfg);
        let mut candidates = Vec::new();
        for (subdir, _pdir, manifest) in found {
            let name = manifest
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("plugin")
                .to_owned();
            let display_name = manifest
                .get("interface")
                .and_then(|i| i.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or(&name)
                .to_owned();
            let description = manifest
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut diagnostics = Vec::new();
            if !is_valid_plugin_name(&name) {
                diagnostics.push(SkillInstallationDiagnostic {
                    code: "invalid_plugin_name".to_owned(),
                    severity: "error".to_owned(),
                    message: format!(
                        "Plugin name '{name}' is not a valid kebab-case identifier; it cannot be installed."
                    ),
                });
            }
            let conflict = installed
                .iter()
                .find(|p| p.scope == target_scope && (p.id == name || p.name == name));
            let would_be_primary = target_scope == "workspace"
                || !installed
                    .iter()
                    .any(|p| p.scope == "workspace" && p.enabled && p.id == name);
            candidates.push(PluginInstallPreviewCandidate {
                plugin_id: name,
                display_name,
                description,
                relative_root_path: subdir.unwrap_or_else(|| ".".to_owned()),
                conflicts_with_plugin_id: conflict.map(|c| c.id.clone()),
                conflicts_with_scope: conflict.map(|c| c.scope.clone()),
                would_be_primary,
                diagnostics,
            });
        }
        let mut desc = mat.descriptor;
        if desc.kind == "skills.sh" {
            desc.kind = "github_shorthand".to_owned();
        }
        Ok(PluginInstallPreview {
            source: desc,
            target_scope: target_scope.to_owned(),
            candidates,
            warnings: Vec::new(),
        })
    }

    pub async fn install_plugin(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
    ) -> Result<PluginCatalogSnapshot, String> {
        self.install_plugin_full(cfg, source, target_scope, None, true, None)
            .await
    }

    pub async fn install_plugin_full(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
        selected_ids: Option<&[String]>,
        overwrite: bool,
        expected_source_hash: Option<&str>,
    ) -> Result<PluginCatalogSnapshot, String> {
        self.install_plugin_with_policy(
            cfg,
            source,
            target_scope,
            selected_ids,
            overwrite,
            expected_source_hash,
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_plugin_with_policy(
        &self,
        cfg: &AgentConfig,
        source: &str,
        target_scope: &str,
        selected_ids: Option<&[String]>,
        overwrite: bool,
        expected_source_hash: Option<&str>,
        allow_local: bool,
    ) -> Result<PluginCatalogSnapshot, String> {
        validate_plugin_target_scope(target_scope)?;
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source_with_policy(
            source,
            &cfg.working_directory,
            &homedir,
            &self.env,
            allow_local,
        )
        .await?;
        let found = discover_plugin_candidates_in_tree(&mat.root_dir)?;
        if found.is_empty() {
            return Err(format!("No valid plugin manifest found in '{source}'."));
        }
        let target_base = match target_scope {
            "user" => cfg.user_plugins_dir.clone(),
            "workspace" => cfg.workspace_plugins_dir.clone(),
            other => return Err(format!("Invalid plugin targetScope: {other}")),
        };

        let mut trusted_local_origins: Vec<(String, String)> = Vec::new();
        self.run_locked(cfg, "plugins-install", || {
            fs::create_dir_all(&target_base).map_err(|e| e.to_string())?;
            for (rel_subdir, pdir, manifest) in &found {
                let name = manifest
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Plugin manifest missing name".to_owned())?;
                if let Some(sel) = selected_ids
                    && !sel.is_empty()
                    && !sel.iter().any(|s| s == name)
                {
                    continue;
                }
                if !is_valid_plugin_name(name) {
                    return Err(format!(
                        "Invalid plugin name '{name}'; expected lowercase alphanumeric words separated by single hyphens."
                    ));
                }
                let computed_hash = compute_source_root_hash(pdir)?;
                if let Some(exp) = expected_source_hash
                    && exp != computed_hash
                {
                    return Err(format!(
                        "Plugin sourceHash mismatch: expected {exp}, got {computed_hash}"
                    ));
                }
                let final_dir = confined_install_path(&target_base, name)?;
                if final_dir.exists() && !overwrite {
                    return Err(format!(
                        "Plugin '{name}' is already installed in {target_scope} scope."
                    ));
                }
                let staging = confined_install_path(
                    &target_base,
                    &format!(".incoming-{name}-{}", Uuid::new_v4()),
                )?;
                let mut staging_guard = StagingDirGuard::new(staging.clone());
                copy_dir_confined(pdir, &staging)?;

                let now = Utc::now().to_rfc3339();
                let mut origin = mat.origin.clone();
                if let Some(sub) = rel_subdir {
                    origin.subdir = Some(match origin.subdir {
                        Some(p) => format!("{p}/{sub}"),
                        None => sub.clone(),
                    });
                }
                origin.source_hash = Some(computed_hash.clone());
                let local_origin = (allow_local && target_scope == "workspace")
                    .then(|| origin.source_path.clone())
                    .flatten();
                let install_record = PluginInstallManifest {
                    version: 1,
                    installed_at: now.clone(),
                    updated_at: now,
                    source: origin,
                    source_hash: Some(computed_hash),
                    marketplace: None,
                };
                let install_dir = staging.join(".cowork-plugin");
                fs::create_dir_all(&install_dir).map_err(|e| e.to_string())?;
                let install_file = install_dir.join("install.json");
                write_text_file_atomic(
                    &install_file,
                    &format!(
                        "{}\n",
                        serde_json::to_string_pretty(&install_record).unwrap_or_default()
                    ),
                    Some(0o600),
                )
                .map_err(|e| e.to_string())?;
                harden_private_file_sync(&install_file);
                if final_dir.exists() {
                    fs::remove_dir_all(&final_dir).map_err(|e| e.to_string())?;
                }
                fs::rename(&staging, &final_dir).map_err(|e| e.to_string())?;
                staging_guard.disarm();
                if let Some(src) = local_origin {
                    trusted_local_origins
                        .push((workspace_plugin_origin_key(target_scope, name), src));
                }
            }
            Ok(())
        })?;
        if allow_local {
            self.record_trusted_workspace_local_origins(cfg, &trusted_local_origins);
        }

        self.read_plugins_catalog(cfg, false).await
    }

    pub async fn check_plugin_update(
        &self,
        cfg: &AgentConfig,
        plugin_id: &str,
        scope: Option<&str>,
    ) -> Result<PluginUpdateCheckResult, String> {
        let (plugins, _) = self.collect_installed_plugins(cfg);
        let entry = plugins
            .into_iter()
            .find(|p| p.id == plugin_id && scope.is_none_or(|s| p.scope == s))
            .ok_or_else(|| format!("Plugin '{plugin_id}' not found."))?;
        let Some(ref remote_src) = entry.install_source else {
            if entry.scope == PluginScope::Workspace.as_str()
                && read_plugin_install_manifest(Path::new(&entry.root_dir))
                    .is_some_and(|m| origin_has_any_source(&m.source))
            {
                return Err(
                    "Workspace plugin update source must be an http(s) URL or a locally installed trusted origin."
                        .to_owned(),
                );
            }
            return Ok(PluginUpdateCheckResult {
                plugin_id: entry.id,
                scope: Some(entry.scope),
                can_update: false,
                reason: Some("Unmanaged plugin cannot check for updates.".to_owned()),
                preview: None,
                installed_source_hash: entry.installed_source_hash,
                latest_source_hash: None,
            });
        };
        let allow_local = plugin_update_allows_local_source(cfg, &entry, remote_src);
        let homedir = Self::homedir_for(cfg);
        let mat = materialize_source_with_policy(
            remote_src,
            &cfg.working_directory,
            &homedir,
            &self.env,
            allow_local,
        )
        .await?;
        let remote_hash = compute_source_root_hash(&mat.root_dir)?;
        let current_hash = entry
            .installed_source_hash
            .clone()
            .or_else(|| compute_source_root_hash(Path::new(&entry.root_dir)).ok());
        let can_update = current_hash.as_deref() != Some(remote_hash.as_str());
        Ok(PluginUpdateCheckResult {
            plugin_id: entry.id,
            scope: Some(entry.scope),
            can_update,
            reason: (!can_update).then(|| "Already up to date.".to_owned()),
            preview: None,
            installed_source_hash: current_hash,
            latest_source_hash: Some(remote_hash),
        })
    }

    pub async fn update_plugin(
        &self,
        cfg: &AgentConfig,
        plugin_id: &str,
        scope: Option<&str>,
    ) -> Result<PluginCatalogSnapshot, String> {
        let (plugins, _) = self.collect_installed_plugins(cfg);
        let entry = plugins
            .into_iter()
            .find(|p| p.id == plugin_id && scope.is_none_or(|s| p.scope == s))
            .ok_or_else(|| format!("Plugin '{plugin_id}' not found."))?;
        let Some(ref remote_src) = entry.install_source else {
            if entry.scope == PluginScope::Workspace.as_str()
                && read_plugin_install_manifest(Path::new(&entry.root_dir))
                    .is_some_and(|m| origin_has_any_source(&m.source))
            {
                return Err(
                    "Workspace plugin update source must be an http(s) URL or a locally installed trusted origin."
                        .to_owned(),
                );
            }
            return Err("Unmanaged plugin cannot be updated.".to_owned());
        };
        let allow_local = plugin_update_allows_local_source(cfg, &entry, remote_src);
        self.install_plugin_with_policy(
            cfg,
            remote_src,
            &entry.scope,
            Some(std::slice::from_ref(&entry.name)),
            true,
            None,
            allow_local,
        )
        .await
    }

    pub fn set_plugin_enabled(
        &self,
        cfg: &AgentConfig,
        plugin_id: &str,
        scope: Option<&str>,
        enabled: bool,
    ) -> Result<(), String> {
        let (plugins, _) = self.collect_installed_plugins(cfg);
        let entry = plugins
            .into_iter()
            .find(|p| p.id == plugin_id && scope.is_none_or(|s| p.scope == s))
            .ok_or_else(|| format!("Plugin '{plugin_id}' not found."))?;
        let pscope = PluginScope::parse(&entry.scope).unwrap_or(PluginScope::Workspace);
        mutate_plugin_overrides(cfg, pscope, |ov| {
            ov.plugins
                .insert(entry.id.clone(), PluginEnableOverride { enabled });
        })
    }

    pub fn delete_plugin(
        &self,
        cfg: &AgentConfig,
        plugin_id: &str,
        scope: Option<&str>,
    ) -> Result<(), String> {
        let (plugins, _) = self.collect_installed_plugins(cfg);
        let entry = plugins
            .into_iter()
            .find(|p| p.id == plugin_id && scope.is_none_or(|s| p.scope == s))
            .ok_or_else(|| format!("Plugin '{plugin_id}' not found."))?;
        let root_path = PathBuf::from(&entry.root_dir);
        self.run_locked(cfg, "plugins-delete", || {
            fs::remove_dir_all(&root_path)
                .map_err(|e| format!("Failed removing plugin '{}': {e}", entry.id))
        })?;
        let pscope = PluginScope::parse(&entry.scope).unwrap_or(PluginScope::Workspace);
        let _ = mutate_plugin_overrides(cfg, pscope, |ov| {
            ov.plugins.remove(&entry.id);
        });
        Ok(())
    }

    // =========================================================================
    // Marketplaces (`cowork/marketplaces/*`)
    // =========================================================================

    /// TS `listConfiguredMarketplaces`: the built-in marketplace followed by persisted entries.
    /// An unreadable registry lists as empty (TS parity) but is left untouched on disk.
    fn read_stored_marketplaces(&self, cfg: &AgentConfig) -> Vec<StoredMarketplaceRecord> {
        let path = marketplaces_file_path(cfg);
        let persisted = try_read_persisted_marketplaces(&path).unwrap_or_else(|error| {
            tracing::warn!(path = %path.display(), %error, "ignoring unreadable marketplace registry");
            Vec::new()
        });
        let builtin = StoredMarketplaceRecord {
            id: marketplace_id_for_repo(BUILTIN_MARKETPLACE_ID),
            repo: BUILTIN_MARKETPLACE_ID.to_owned(),
            git_ref: "main".to_owned(),
            marketplace_path: DEFAULT_MARKETPLACE_PATH.to_owned(),
            built_in: true,
            added_at: None,
        };
        let mut out = vec![builtin];
        out.extend(persisted);
        out
    }

    pub async fn read_marketplaces(
        &self,
        cfg: &AgentConfig,
    ) -> Result<Vec<MarketplaceCatalogEntry>, String> {
        let (mps, _, _, _, _) = self.load_all_marketplaces(cfg).await;
        Ok(mps)
    }

    pub async fn read_marketplace_detail(
        &self,
        cfg: &AgentConfig,
        id: &str,
    ) -> Result<MarketplaceDetail, String> {
        let records = self.read_stored_marketplaces(cfg);
        let wanted = marketplace_id_for_repo(id);
        let rec = records
            .into_iter()
            .find(|m| m.id == wanted)
            .ok_or_else(|| format!("Marketplace '{id}' not found."))?;
        let (entry, plugins, skills) = self.fetch_single_marketplace(cfg, rec).await;
        if let Some(ref err) = entry.fetch_error {
            return Err(err.clone());
        }
        let (installed_plugins, _) = self.collect_installed_plugins(cfg);
        let installed_skills = self.collect_skill_installations(cfg);

        // Discovery returns workspace copies first. Match the marketplace as well
        // as the name so unrelated local plugins do not contribute connectors.
        // Native installs record their source, legacy installs also record the
        // marketplace name.
        let mut connectors = Vec::new();
        let detail_plugins = plugins
            .into_iter()
            .map(|p| {
                let installed = installed_plugins.iter().find(|plugin| {
                    plugin.name == p.name
                        && plugin.marketplace.as_ref().map_or_else(
                            || {
                                same_install_source(
                                    plugin.install_source.as_deref(),
                                    &p.install_source,
                                )
                            },
                            |marketplace| marketplace.name == p.marketplace.name,
                        )
                });
                if let Some(plugin) = installed {
                    connectors.extend(plugin.mcp_servers.iter().map(|server| {
                        json!({
                            "name": server,
                            "pluginName": plugin.id,
                            "pluginDisplayName": plugin.display_name,
                            "installed": true,
                        })
                    }));
                }
                MarketplaceDetailPluginEntry {
                    built_in: p.built_in.then_some(true),
                    name: p.name,
                    display_name: p.display_name,
                    category: p.marketplace.category,
                    installed: installed.is_some(),
                    enabled: installed.map(|plugin| plugin.enabled),
                    install_source: (installed.is_none() && !p.install_source.is_empty())
                        .then_some(p.install_source),
                    skills: installed
                        .into_iter()
                        .flat_map(|plugin| &plugin.skills)
                        .map(|skill| skill.raw_name.clone())
                        .collect(),
                    mcp_servers: installed
                        .map(|plugin| plugin.mcp_servers.clone())
                        .unwrap_or_default(),
                }
            })
            .collect();

        let detail_skills = skills
            .into_iter()
            .map(|s| {
                let installed = installed_skills.iter().find(|skill| {
                    skill.plugin.is_none()
                        && skill.name == s.name
                        && skill.origin.as_ref().is_some_and(|origin| {
                            origin
                                .repo
                                .as_deref()
                                .is_some_and(|repo| repo.eq_ignore_ascii_case(&entry.repo))
                                || same_install_source(
                                    reconstruct_origin_source(origin).as_deref(),
                                    &s.install_source,
                                )
                        })
                });
                MarketplaceDetailSkillEntry {
                    name: s.name,
                    display_name: s.display_name,
                    category: Some(s.category),
                    installed: installed.is_some(),
                    enabled: installed.map(|skill| skill.enabled),
                    install_source: (installed.is_none() && !s.install_source.is_empty())
                        .then_some(s.install_source),
                }
            })
            .collect();

        Ok(MarketplaceDetail {
            source: entry,
            plugins: detail_plugins,
            skills: detail_skills,
            connectors,
        })
    }

    pub async fn add_marketplace(
        &self,
        cfg: &AgentConfig,
        input: MarketplaceSourceInput,
    ) -> Result<Vec<MarketplaceCatalogEntry>, String> {
        let repo = normalize_marketplace_repo(&input.source)?;
        // Same defaults/trimming as the TS read path, so the stored record round-trips unchanged.
        let git_ref = input
            .git_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
            .to_owned();
        remote_source::validate_git_ref(&git_ref)?;
        let mp_path = input
            .marketplace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_MARKETPLACE_PATH)
            .to_owned();
        remote_source::validate_relative_repo_path("marketplacePath", &mp_path)?;

        let id = marketplace_id_for_repo(&repo);
        if id == marketplace_id_for_repo(BUILTIN_MARKETPLACE_ID) {
            return Err(format!(
                "Marketplace \"{repo}\" is the built-in marketplace and is always available."
            ));
        }
        let cfg_path = marketplaces_file_path(cfg);
        if try_read_persisted_marketplaces(&cfg_path)?
            .iter()
            .any(|m| m.id == id)
        {
            return Err(format!("Marketplace \"{repo}\" is already configured."));
        }

        let record = StoredMarketplaceRecord {
            id,
            repo,
            git_ref,
            marketplace_path: mp_path,
            built_in: false,
            added_at: Some(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        };

        let (entry, _, _) = self.fetch_single_marketplace(cfg, record.clone()).await;
        if let Some(err) = entry.fetch_error {
            return Err(format!(
                "Failed to validate marketplace '{}': {err}",
                record.repo
            ));
        }

        self.run_locked(cfg, "marketplaces-json", || {
            let mut existing = try_read_persisted_marketplaces(&cfg_path)?;
            if existing.iter().any(|m| m.id == record.id) {
                return Err(format!(
                    "Marketplace \"{}\" is already configured.",
                    record.repo
                ));
            }
            existing.push(record.clone());
            write_persisted_marketplaces(&cfg_path, &existing)
        })?;

        self.read_marketplaces(cfg).await
    }

    pub async fn remove_marketplace(
        &self,
        cfg: &AgentConfig,
        id: &str,
    ) -> Result<Vec<MarketplaceCatalogEntry>, String> {
        let wanted = marketplace_id_for_repo(id);
        if wanted == marketplace_id_for_repo(BUILTIN_MARKETPLACE_ID) {
            return Err("Built-in marketplace cannot be removed.".to_owned());
        }
        let cfg_path = marketplaces_file_path(cfg);
        self.run_locked(cfg, "marketplaces-json", || {
            let existing = try_read_persisted_marketplaces(&cfg_path)?;
            let before = existing.len();
            let remaining: Vec<_> = existing.into_iter().filter(|m| m.id != wanted).collect();
            if remaining.len() == before {
                return Err(format!("Marketplace \"{id}\" is not configured."));
            }
            write_persisted_marketplaces(&cfg_path, &remaining)
        })?;
        self.read_marketplaces(cfg).await
    }

    async fn load_all_marketplaces(
        &self,
        cfg: &AgentConfig,
    ) -> (
        Vec<MarketplaceCatalogEntry>,
        Vec<MarketplacePluginCatalogEntry>,
        Vec<MarketplaceSkillCatalogEntry>,
        Vec<String>,
        bool,
    ) {
        let records = self.read_stored_marketplaces(cfg);
        let mut entries = Vec::new();
        let mut all_plugins = Vec::new();
        let mut all_skills = Vec::new();
        let mut warnings = Vec::new();
        let mut partial = false;

        for rec in records {
            let (entry, plugs, sks) = self.fetch_single_marketplace(cfg, rec).await;
            if let Some(ref err) = entry.fetch_error {
                partial = true;
                warnings.push(format!("Marketplace '{}': {err}", entry.id));
            }
            entries.push(entry);
            all_plugins.extend(plugs);
            all_skills.extend(sks);
        }

        (entries, all_plugins, all_skills, warnings, partial)
    }

    async fn fetch_single_marketplace(
        &self,
        cfg: &AgentConfig,
        rec: StoredMarketplaceRecord,
    ) -> (
        MarketplaceCatalogEntry,
        Vec<MarketplacePluginCatalogEntry>,
        Vec<MarketplaceSkillCatalogEntry>,
    ) {
        let url = format!("https://github.com/{}", rec.repo);
        let Some((owner, repo_name)) = rec.repo.split_once('/') else {
            return (
                MarketplaceCatalogEntry {
                    id: rec.id,
                    repo: rec.repo,
                    git_ref: rec.git_ref,
                    url,
                    marketplace_path: rec.marketplace_path,
                    built_in: rec.built_in,
                    display_name: None,
                    plugin_count: Some(0),
                    skill_count: Some(0),
                    fetch_error: Some("Invalid owner/repo".to_owned()),
                    added_at: rec.added_at,
                },
                Vec::new(),
                Vec::new(),
            );
        };

        let raw_res = remote_source::fetch_github_raw_text(
            &self.env,
            owner,
            repo_name,
            &rec.git_ref,
            &rec.marketplace_path,
        )
        .await;

        let raw_text = match raw_res {
            Ok(t) => t,
            Err(err) => {
                return (
                    MarketplaceCatalogEntry {
                        id: rec.id,
                        repo: rec.repo,
                        git_ref: rec.git_ref,
                        url,
                        marketplace_path: rec.marketplace_path,
                        built_in: rec.built_in,
                        display_name: None,
                        plugin_count: Some(0),
                        skill_count: Some(0),
                        fetch_error: Some(err),
                        added_at: rec.added_at,
                    },
                    Vec::new(),
                    Vec::new(),
                );
            }
        };

        let parsed: RemoteMarketplaceJson = match serde_json::from_str(&raw_text) {
            Ok(v) => v,
            Err(e) => {
                return (
                    MarketplaceCatalogEntry {
                        id: rec.id,
                        repo: rec.repo,
                        git_ref: rec.git_ref,
                        url,
                        marketplace_path: rec.marketplace_path,
                        built_in: rec.built_in,
                        display_name: None,
                        plugin_count: Some(0),
                        skill_count: Some(0),
                        fetch_error: Some(format!("Invalid marketplace.json: {e}")),
                        added_at: rec.added_at,
                    },
                    Vec::new(),
                    Vec::new(),
                );
            }
        };

        let mp_name = parsed.name.clone().unwrap_or_else(|| rec.id.clone());
        let mp_disp = parsed.interface.and_then(|i| i.display_name);

        let mut plugins = Vec::new();
        for p in parsed.plugins {
            let install_source = resolve_marketplace_item_install_source(
                &rec.repo,
                &rec.git_ref,
                p.source.as_ref(),
                &format!("plugins/{}", p.name),
            );
            let display_name = p.display_name.clone().unwrap_or_else(|| p.name.clone());
            plugins.push(MarketplacePluginCatalogEntry {
                built_in: marketplace_plugin_is_built_in(cfg, &rec.repo, &p.name),
                id: format!("{}@{}", p.name, mp_name),
                name: p.name,
                display_name,
                description: p.description.unwrap_or_default(),
                scope: "user".to_owned(),
                discovery_kind: "marketplace".to_owned(),
                installed: false,
                enabled: false,
                interface: None,
                marketplace: MarketplaceMetadataWire {
                    name: mp_name.clone(),
                    display_name: mp_disp.clone(),
                    category: p.category,
                    installation_policy: None,
                    authentication_policy: p.authentication,
                    source_hash: p.source_hash,
                },
                install_source,
                warnings: Vec::new(),
            });
        }

        let mut skills = Vec::new();
        for s in parsed.skills {
            let install_source = resolve_marketplace_item_install_source(
                &rec.repo,
                &rec.git_ref,
                s.source.as_ref(),
                &format!("skills/{}", s.name),
            );
            let display_name = s.display_name.clone().unwrap_or_else(|| s.name.clone());
            let category = s.category.unwrap_or_else(|| "General".to_owned());
            skills.push(MarketplaceSkillCatalogEntry {
                id: format!("{}@{}", s.name, mp_name),
                name: s.name,
                display_name,
                description: s.description.unwrap_or_default(),
                category: category.clone(),
                scope: "user".to_owned(),
                discovery_kind: "marketplace".to_owned(),
                installed: false,
                enabled: false,
                interface: None,
                marketplace: MarketplaceMetadataWire {
                    name: mp_name.clone(),
                    display_name: mp_disp.clone(),
                    category: Some(category),
                    installation_policy: None,
                    authentication_policy: None,
                    source_hash: s.source_hash,
                },
                install_source,
                warnings: Vec::new(),
            });
        }

        let entry = MarketplaceCatalogEntry {
            id: rec.id,
            repo: rec.repo,
            git_ref: rec.git_ref,
            url,
            marketplace_path: rec.marketplace_path,
            built_in: rec.built_in,
            display_name: mp_disp.or(Some(mp_name)),
            plugin_count: Some(plugins.len()),
            skill_count: Some(skills.len()),
            fetch_error: None,
            added_at: rec.added_at,
        };
        (entry, plugins, skills)
    }
}

fn validate_skill_target_scope(scope: &str) -> Result<(), String> {
    if scope == "global" || scope == "project" {
        Ok(())
    } else {
        Err(format!(
            "Invalid skill targetScope '{scope}'; expected 'global' or 'project'."
        ))
    }
}

fn validate_plugin_target_scope(scope: &str) -> Result<(), String> {
    if scope == "user" || scope == "workspace" {
        Ok(())
    } else {
        Err(format!(
            "Invalid plugin targetScope '{scope}'; expected 'user' or 'workspace'."
        ))
    }
}

/// Plugin ids become install directory names, so they must be kebab-case: the same rule the
/// original TypeScript manifest schema enforced (`/^[a-z0-9]+(?:-[a-z0-9]+)*$/`).
pub fn is_valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Join one directory-name component onto an install root and prove the result is a direct
/// child of that root. Independent of any name validation done by the caller: rejects empty,
/// `.`/`..`, absolute paths and anything containing a path separator, then re-checks the joined
/// path (lexically and against the canonical root) so a later change to name validation cannot
/// reintroduce a traversal.
fn confined_install_path(base: &Path, child: &str) -> Result<PathBuf, String> {
    let reject = || format!("Refusing unsafe install directory name '{child}'.");
    if child.is_empty()
        || child == "."
        || child == ".."
        || child.contains(['/', '\\', '\0'])
        || Path::new(child).is_absolute()
    {
        return Err(reject());
    }
    let joined = base.join(child);
    let mut tail = joined
        .strip_prefix(base)
        .map_err(|_| reject())?
        .components();
    match (tail.next(), tail.next()) {
        (Some(std::path::Component::Normal(c)), None) if c == std::ffi::OsStr::new(child) => {}
        _ => return Err(reject()),
    }
    if joined.parent() != Some(base) {
        return Err(reject());
    }
    // The root itself must exist (callers create it first); its canonical form plus the single
    // validated component must still be inside it once symlinks in the root path are resolved.
    let canonical_base =
        fs::canonicalize(base).map_err(|e| format!("Invalid install root: {e}"))?;
    let canonical_joined = canonical_base.join(child);
    if canonical_joined.parent() != Some(canonical_base.as_path()) {
        return Err(reject());
    }
    Ok(joined)
}

struct StagingDirGuard {
    path: Option<PathBuf>,
}

impl StagingDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Copies `src` into a hidden `.incoming-*` sibling under `base`, writes `manifest` into it, then
/// swaps it into `base/<dir_name>`. Any existing root is first moved to a `.backup-*` sibling,
/// restored if the swap fails and removed once it succeeds, so a failed copy never loses the
/// previous installation (TS `replacePluginInstallRoot`).
fn stage_and_swap_skill_root(
    src: &Path,
    base: &Path,
    dir_name: &str,
    manifest: &SkillInstallManifest,
) -> Result<(), String> {
    let destination = confined_install_path(base, dir_name)?;
    let staging = confined_install_path(base, &format!(".incoming-{dir_name}-{}", Uuid::new_v4()))?;
    let staged = copy_dir_confined(src, &staging).and_then(|()| {
        let manifest_path = staging.join(".cowork-skill.json");
        write_text_file_atomic(
            &manifest_path,
            &format!(
                "{}\n",
                serde_json::to_string_pretty(manifest).unwrap_or_default()
            ),
            Some(0o600),
        )
        .map_err(|e| e.to_string())?;
        harden_private_file_sync(&manifest_path);
        Ok(())
    });
    if let Err(e) = staged {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }

    let backup = if fs::symlink_metadata(&destination).is_ok() {
        let backup =
            confined_install_path(base, &format!(".backup-{dir_name}-{}", Uuid::new_v4()))?;
        if let Err(e) = fs::rename(&destination, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("Failed replacing skill '{dir_name}': {e}"));
        }
        Some(backup)
    } else {
        None
    };
    if let Err(e) = fs::rename(&staging, &destination) {
        if let Some(backup) = &backup {
            let _ = fs::rename(backup, &destination);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("Failed replacing skill '{dir_name}': {e}"));
    }
    if let Some(backup) = backup {
        // The new root is live; a leftover hidden backup is harmless and skipped by scans.
        let _ = remove_path_entry(&backup);
    }
    Ok(())
}

/// Removes a directory tree, or a file/symlink, without following a symlink at `path`.
fn remove_path_entry(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

/// Reads a UTF-8 extension file without following a final-component symlink (or Windows reparse
/// point), rejecting non-regular files and contents exceeding `max_bytes` before UTF-8 decoding.
fn read_extension_text_bounded(path: &Path, max_bytes: u64) -> io::Result<String> {
    let file = open_no_follow(path)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds {max_bytes} bytes", path.display()),
        ));
    }
    restore_blocking_mode(&file);
    let initial_cap = usize::try_from(meta.len().min(64 * 1024)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(initial_cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds {max_bytes} bytes", path.display()),
        ));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn discover_skill_candidates_in_tree(
    root: &Path,
) -> Result<Vec<(Option<String>, PathBuf, DiscoveredSkill)>, String> {
    let root_md = root.join("SKILL.md");
    if let Ok(meta) = fs::symlink_metadata(&root_md) {
        let ft = meta.file_type();
        if ft.is_symlink() || is_reparse_point(&meta) {
            return Err(format!(
                "Refusing to read symlinked SKILL.md at {}",
                root_md.display()
            ));
        }
        if ft.is_file() {
            let raw = read_extension_text_bounded(&root_md, MAX_SKILL_MD_BYTES)
                .map_err(|e| e.to_string())?;
            // Root dir name in temp staging may be random (`cowork-gh-src-...`), so validate via parsed name slug!
            let parsed = parse_candidate_skill_md(root, &root_md, &raw, false)?;
            return Ok(vec![(None, root.to_path_buf(), parsed)]);
        }
    }

    let mut out: Vec<(Option<String>, PathBuf, DiscoveredSkill)> = Vec::new();
    for base in [root.to_path_buf(), root.join("skills")] {
        let Ok(rd) = fs::read_dir(&base) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let md = dir.join("SKILL.md");
            let Ok(meta) = fs::symlink_metadata(&md) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() || is_reparse_point(&meta) || !ft.is_file() {
                continue;
            }
            if let Ok(raw) = read_extension_text_bounded(&md, MAX_SKILL_MD_BYTES)
                && let Ok(parsed) = parse_candidate_skill_md(&dir, &md, &raw, true)
            {
                let rel = dir
                    .strip_prefix(root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"));
                if !out.iter().any(|(_, _, p)| p.name == parsed.name) {
                    out.push((rel, dir, parsed));
                }
            }
        }
    }
    Ok(out)
}

fn parse_candidate_skill_md(
    dir: &Path,
    skill_md: &Path,
    raw: &str,
    enforce_dir_match: bool,
) -> Result<DiscoveredSkill, String> {
    if enforce_dir_match {
        return parse_and_validate_skill_md(dir, skill_md, raw, SkillScope::Global, true);
    }
    // Single-skill root: copy/alias check by parsing without dir-name mismatch, then enforcing frontmatter slug
    let (yaml_opt, _) = cowork_tools::split_yaml_frontmatter(raw);
    let yaml = yaml_opt.ok_or_else(|| "Missing YAML frontmatter in SKILL.md.".to_owned())?;
    let fm = cowork_tools::parse_skill_frontmatter(&yaml)
        .map_err(|e| format!("Invalid YAML frontmatter: {e}"))?;
    let slug = fm
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "SKILL.md frontmatter missing 'name'.".to_owned())?;
    if !cowork_tools::is_valid_skill_slug(slug) {
        return Err(format!("Invalid skill name slug '{slug}'."));
    }
    if fm
        .description
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
    {
        return Err("SKILL.md frontmatter missing 'description'.".to_owned());
    }
    parse_and_validate_skill_md(dir, skill_md, raw, SkillScope::Bundled, false)
}

fn discover_plugin_candidates_in_tree(
    root: &Path,
) -> Result<Vec<(Option<String>, PathBuf, Value)>, String> {
    if has_plugin_manifest_file(root) {
        return Ok(vec![(
            None,
            root.to_path_buf(),
            read_plugin_manifest_json(root),
        )]);
    }
    let mut out = Vec::new();
    for base in [root.to_path_buf(), root.join("plugins")] {
        let Ok(rd) = fs::read_dir(&base) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            if has_plugin_manifest_file(&dir) {
                let rel = dir
                    .strip_prefix(root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"));
                out.push((rel, dir.clone(), read_plugin_manifest_json(&dir)));
            }
        }
    }
    Ok(out)
}

fn has_plugin_manifest_file(dir: &Path) -> bool {
    [
        ".cowork-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        ".claude-plugin/plugin.json",
    ]
    .iter()
    .any(|rel| dir.join(rel).is_file())
}

fn read_plugin_manifest_json(dir: &Path) -> Value {
    for rel in [
        ".cowork-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        ".claude-plugin/plugin.json",
    ] {
        let p = dir.join(rel);
        if let Ok(s) = read_extension_text_bounded(&p, MAX_PLUGIN_MANIFEST_BYTES)
            && let Ok(v) = serde_json::from_str::<Value>(&s)
        {
            return v;
        }
    }
    json!({})
}

fn read_plugin_install_manifest(dir: &Path) -> Option<PluginInstallManifest> {
    for rel in [".cowork-plugin/install.json", ".codex-plugin/install.json"] {
        let p = dir.join(rel);
        let Ok(s) = read_extension_text_bounded(&p, MAX_PLUGIN_INSTALL_MANIFEST_BYTES) else {
            continue;
        };
        if let Ok(m) = serde_json::from_str::<PluginInstallManifest>(&s) {
            return Some(m);
        }
        if let Some(m) = decode_legacy_plugin_install_manifest(&s, &p) {
            return Some(m);
        }
    }
    None
}

/// Install sidecar written by the TypeScript harness: `{ marketplace?: {...}, bootstrap?: {...} }`
/// with no `version` / timestamps / origin. Its `marketplace.sourceInput` was the plugin's update
/// source and `marketplace.sourceHash` its installed hash.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyPluginInstallMetadata {
    #[serde(default)]
    marketplace: Option<LegacyPluginMarketplaceMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyPluginMarketplaceMetadata {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    installation_policy: Option<String>,
    #[serde(default)]
    authentication_policy: Option<String>,
    #[serde(default)]
    source_input: Option<String>,
    #[serde(default)]
    source_hash: Option<String>,
}

/// Migrates a legacy TypeScript install sidecar in memory so marketplace installs stay managed
/// (updatable from their recorded `sourceInput`). The next update rewrites the file in the
/// current format via `install_plugin_full`.
fn decode_legacy_plugin_install_manifest(raw: &str, path: &Path) -> Option<PluginInstallManifest> {
    let legacy: LegacyPluginInstallMetadata = serde_json::from_str(raw).ok()?;
    let mp = legacy.marketplace?;
    let non_empty = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let name = non_empty(Some(mp.name))?;
    let source_hash = non_empty(mp.source_hash);
    let recorded_at = fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| chrono::DateTime::<Utc>::from(t).to_rfc3339())
        .unwrap_or_default();
    Some(PluginInstallManifest {
        version: 0,
        installed_at: recorded_at.clone(),
        updated_at: recorded_at,
        // `reconstruct_origin_source` returns `url` verbatim, preserving the raw source input
        // (shorthand, tree URL, or local path) exactly as the TypeScript updater used it.
        source: SkillOriginMetadata {
            kind: "marketplace".to_owned(),
            url: non_empty(mp.source_input),
            repo: None,
            git_ref: None,
            subdir: None,
            source_path: None,
            source_hash: source_hash.clone(),
            commit_sha: None,
        },
        source_hash: source_hash.clone(),
        marketplace: Some(MarketplaceMetadataWire {
            name,
            display_name: non_empty(mp.display_name),
            category: non_empty(mp.category),
            installation_policy: non_empty(mp.installation_policy),
            authentication_policy: non_empty(mp.authentication_policy),
            source_hash,
        }),
    })
}

const MAX_PLUGIN_ICON_BYTES: u64 = 256 * 1024;
const MAX_PLUGIN_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PLUGIN_INSTALL_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_PLUGIN_MCP_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SKILL_MD_BYTES: u64 = 1024 * 1024;
const MAX_TRUSTED_WORKSPACE_ORIGINS_BYTES: u64 = 2 * 1024 * 1024;
const NO_SKILL_UPDATE_SOURCE_MSG: &str = "Skill installation has no remote/local source URL.";

fn plugin_icon_mime(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("svg") => Some("image/svg+xml"),
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}

fn encode_plugin_icon(plugin_root: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    let candidate = plugin_root.join(trimmed);
    // Validate the file extension against the allowlist before touching the filesystem.
    plugin_icon_mime(&candidate)?;
    // Manifest-supplied: gate lexically before the filesystem sees it (a Windows UNC ref would
    // make the host contact a remote server).
    if !cowork_tools::context::passes_pre_canonical_gate(&candidate, plugin_root) {
        return None;
    }
    let canonical_root = fs::canonicalize(plugin_root).ok()?;
    let resolved = fs::canonicalize(&candidate).ok()?;
    if !resolved.starts_with(&canonical_root) {
        return None;
    }
    let mime = plugin_icon_mime(&resolved)?;
    let file = cowork_storage::safe_open::open_no_follow(&resolved).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_PLUGIN_ICON_BYTES {
        return None;
    }
    cowork_storage::safe_open::restore_blocking_mode(&file);
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_PLUGIN_ICON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PLUGIN_ICON_BYTES {
        return None;
    }
    Some(format!("data:{mime};base64,{}", BASE64.encode(&bytes)))
}

/// Child directories of every declared plugin skills directory, each directory's children sorted,
/// in manifest order (TS `readPluginSkillDirents`). Unreadable skills directories are skipped.
fn list_plugin_skill_dirs(skills_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for skills_dir in skills_dirs {
        let Ok(rd) = fs::read_dir(skills_dir) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        out.extend(dirs);
    }
    out
}

/// Maps a wire scope (`SkillEntryWire::source`, `SkillInstallationEntry::scope`) back to its
/// [`SkillScope`]; anything unrecognized gets the strictest (workspace) confinement.
fn skill_scope_from_wire(scope: &str) -> SkillScope {
    match scope {
        "built-in" => SkillScope::Bundled,
        "global" => SkillScope::Global,
        "user" => SkillScope::User,
        _ => SkillScope::Project,
    }
}

fn build_plugin_skill_summaries(
    cfg: &AgentConfig,
    plugin: &DiscoveredPluginRoot,
    overrides: &cowork_mcp::plugin_overrides::PluginOverridesFile,
) -> Vec<PluginSkillSummaryWire> {
    let mut out = Vec::new();
    for dir in list_plugin_skill_dirs(&plugin.skills_dirs) {
        let md = dir.join("SKILL.md");
        let skill_scope = match plugin.scope {
            PluginScope::Workspace => SkillScope::Project,
            PluginScope::User => SkillScope::User,
        };
        let Ok(raw) = read_skill_md_confined(&dir, skill_scope) else {
            continue;
        };
        let Ok(parsed) = parse_and_validate_skill_md(&dir, &md, &raw, SkillScope::Project, true)
        else {
            continue;
        };
        let qualified = format!("{}:{}", plugin.name, parsed.name);
        let ov_key = plugin_skill_override_key(&plugin.id, &parsed.name);
        let enabled = plugin.enabled
            && overrides
                .skills
                .get(&ov_key)
                .or_else(|| overrides.skills.get(&qualified))
                .map(|o| o.enabled)
                .unwrap_or(true);
        out.push(PluginSkillSummaryWire {
            replaced_by: plugin_skill_replacement(cfg, plugin, overrides, &parsed.name)
                .map(str::to_owned),
            name: qualified,
            raw_name: parsed.name,
            description: parsed.description,
            enabled,
            root_dir: dir.to_string_lossy().into_owned(),
            skill_path: md.to_string_lossy().into_owned(),
            triggers: parsed.triggers,
            interface: parsed.interface,
        });
    }
    // TS `readPluginSkillSummaries` orders bundled skills by raw name across all directories.
    out.sort_by(|a, b| a.raw_name.cmp(&b.raw_name));
    out
}

fn list_plugin_mcp_names(mcp_path: &Path) -> Vec<String> {
    let Ok(raw) = read_extension_text_bounded(mcp_path, MAX_PLUGIN_MCP_CONFIG_BYTES) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let map = val
        .get("mcpServers")
        .and_then(Value::as_object)
        .or_else(|| val.as_object());
    let Some(map) = map else {
        return Vec::new();
    };
    let mut names: Vec<String> = map.keys().cloned().collect();
    names.sort();
    names
}

/// Trusted user-tier registry (`~/.cowork/config/trusted-workspace-origins.json`) recording local
/// `source_path` origins from explicit workspace/project installs initiated on this machine.
/// Workspace-scoped manifests (`.cowork-skill.json`, `install.json`) live inside potentially
/// untrusted repositories and may only reference local paths that match an entry recorded here.
#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustedWorkspaceOriginsFile {
    #[serde(default)]
    workspaces: BTreeMap<String, BTreeMap<String, String>>,
}

impl TrustedWorkspaceOriginsFile {
    fn contains(&self, cfg: &AgentConfig, key: &str, source_path: &str) -> bool {
        let trimmed = source_path.trim();
        if trimmed.is_empty() || is_unc_or_device_path(trimmed) {
            return false;
        }
        let ws_key = workspace_origin_root_key(cfg);
        self.workspaces
            .get(&ws_key)
            .and_then(|entries| entries.get(key))
            .is_some_and(|recorded| recorded == source_path)
    }
}

fn trusted_workspace_origins_path(cfg: &AgentConfig) -> PathBuf {
    cfg.user_cowork_dir
        .join("config")
        .join("trusted-workspace-origins.json")
}

fn workspace_origin_root_key(cfg: &AgentConfig) -> String {
    canonicalize_sync(&cfg.working_directory)
        .to_string_lossy()
        .into_owned()
}

fn workspace_skill_origin_key(scope: &str, name: &str, installation_id: &str) -> String {
    format!("skill:{scope}:{name}:{installation_id}")
}

fn workspace_plugin_origin_key(scope: &str, name: &str) -> String {
    format!("plugin:{scope}:{name}")
}

fn read_trusted_workspace_origins(cfg: &AgentConfig) -> TrustedWorkspaceOriginsFile {
    let path = trusted_workspace_origins_path(cfg);
    let Ok(file) = cowork_storage::safe_open::open_no_follow(&path) else {
        return TrustedWorkspaceOriginsFile::default();
    };
    let Ok(meta) = file.metadata() else {
        return TrustedWorkspaceOriginsFile::default();
    };
    if !meta.is_file() || meta.len() > MAX_TRUSTED_WORKSPACE_ORIGINS_BYTES {
        return TrustedWorkspaceOriginsFile::default();
    }
    cowork_storage::safe_open::restore_blocking_mode(&file);
    let mut raw = String::new();
    if file
        .take(MAX_TRUSTED_WORKSPACE_ORIGINS_BYTES + 1)
        .read_to_string(&mut raw)
        .is_err()
        || raw.len() as u64 > MAX_TRUSTED_WORKSPACE_ORIGINS_BYTES
    {
        return TrustedWorkspaceOriginsFile::default();
    }
    serde_json::from_str(&raw).unwrap_or_default()
}

fn is_unc_or_device_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with(r"\\") || trimmed.starts_with("//") || trimmed.starts_with(r"\??\")
}

fn is_http_origin_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    !is_unc_or_device_path(trimmed)
        && url::Url::parse(trimmed)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

fn origin_has_any_source(origin: &SkillOriginMetadata) -> bool {
    origin
        .source_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || origin.repo.as_deref().is_some_and(|s| !s.trim().is_empty())
        || origin.url.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn plugin_update_allows_local_source(
    cfg: &AgentConfig,
    entry: &InstalledPluginCatalogEntry,
    remote_src: &str,
) -> bool {
    if entry.scope != PluginScope::Workspace.as_str() {
        return true;
    }
    let Some(manifest) = read_plugin_install_manifest(Path::new(&entry.root_dir)) else {
        return false;
    };
    let key = workspace_plugin_origin_key(&entry.scope, &entry.name);
    manifest.source.source_path.as_deref().is_some_and(|p| {
        p == remote_src && read_trusted_workspace_origins(cfg).contains(cfg, &key, p)
    })
}

fn resolve_skill_update_origin_source(
    cfg: &AgentConfig,
    entry: &SkillInstallationEntry,
    origin: &SkillOriginMetadata,
) -> Result<(String, bool), String> {
    if !origin_has_any_source(origin) {
        return Err(NO_SKILL_UPDATE_SOURCE_MSG.to_owned());
    }
    let is_workspace = entry.scope == SkillScope::Project.as_str()
        || entry
            .plugin
            .as_ref()
            .is_some_and(|p| p.scope == PluginScope::Workspace.as_str());
    let (allow_local, strict_remote) = if is_workspace {
        let key = workspace_skill_origin_key(&entry.scope, &entry.name, &entry.installation_id);
        let trusted = origin
            .source_path
            .as_deref()
            .is_some_and(|p| read_trusted_workspace_origins(cfg).contains(cfg, &key, p));
        (trusted, true)
    } else {
        (true, false)
    };
    reconstruct_origin_source_checked(origin, allow_local, strict_remote)
        .map(|source| (source, allow_local))
        .ok_or_else(|| {
            if is_workspace {
                "Workspace skill update source must be an http(s) URL or a locally installed trusted origin."
                    .to_owned()
            } else {
                "Skill installation update source is invalid or unsupported.".to_owned()
            }
        })
}

/// Update source for a recorded origin. GitHub origins re-resolve the *requested* ref (branch,
/// tag, or an explicitly pinned SHA), never the commit the previous download resolved to, so
/// moving sources pick up upstream changes while explicit SHA installs stay pinned.
fn reconstruct_origin_source(origin: &SkillOriginMetadata) -> Option<String> {
    reconstruct_origin_source_checked(origin, true, false)
}

fn reconstruct_origin_source_checked(
    origin: &SkillOriginMetadata,
    allow_local_source_path: bool,
    strict_remote_origin: bool,
) -> Option<String> {
    if let Some(ref p) = origin.source_path {
        let trimmed = p.trim();
        if trimmed.is_empty() || !allow_local_source_path || is_unc_or_device_path(trimmed) {
            return None;
        }
        return Some(p.clone());
    }
    if let Some(ref repo) = origin.repo {
        if strict_remote_origin && !is_valid_marketplace_repo_slug(repo) {
            return None;
        }
        // No recorded ref means the repository's default branch.
        let raw_ref = requested_origin_ref(origin).unwrap_or_else(|| "HEAD".to_owned());
        if strict_remote_origin && remote_source::validate_git_ref(&raw_ref).is_err() {
            return None;
        }
        if strict_remote_origin
            && let Some(ref sub) = origin.subdir
            && remote_source::validate_relative_repo_path("subdir", sub).is_err()
        {
            return None;
        }
        let git_ref = remote_source::git_ref_url_segment(&raw_ref);
        return Some(match origin.subdir {
            Some(ref sub) => format!("https://github.com/{repo}/tree/{git_ref}/{sub}"),
            None => format!("https://github.com/{repo}/tree/{git_ref}"),
        });
    }
    origin.url.as_deref().and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_unc_or_device_path(trimmed) {
            return None;
        }
        if strict_remote_origin && !is_http_origin_url(trimmed) {
            return None;
        }
        Some(raw.to_owned())
    })
}

/// Records written before `commitSha` existed stored the resolved commit SHA in `ref`. For
/// those, the ref in the original source URL is the requested one (none: default branch); a
/// SHA the user requested explicitly is in that URL too, so it stays pinned.
fn requested_origin_ref(origin: &SkillOriginMetadata) -> Option<String> {
    let recorded = origin
        .git_ref
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    if origin.commit_sha.is_none()
        && recorded.is_some_and(is_full_commit_sha)
        && let Some(url) = origin.url.as_deref()
    {
        return remote_source::git_ref_from_source_url(url);
    }
    recorded.map(str::to_owned)
}

fn is_full_commit_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolves `owner/repo` (or a github.com URL) to a repo slug that TS `isValidRepoSlug` accepts;
/// TS silently drops persisted entries whose repo fails that check.
fn normalize_marketplace_repo(raw: &str) -> Result<String, String> {
    let repo = parse_marketplace_repo(raw)?;
    if is_valid_marketplace_repo_slug(&repo) {
        Ok(repo)
    } else {
        Err(format!(
            "Invalid marketplace GitHub repo '{raw}'; expected 'owner/repo'."
        ))
    }
}

fn parse_marketplace_repo(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Ok(u) = url::Url::parse(trimmed) {
        let segs: Vec<&str> = u
            .path_segments()
            .map(|c| c.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if segs.len() >= 2 {
            return Ok(format!("{}/{}", segs[0], segs[1].trim_end_matches(".git")));
        }
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() == 2 {
        return Ok(format!(
            "{}/{}",
            parts[0],
            parts[1].trim_end_matches(".git")
        ));
    }
    Err(format!(
        "Invalid marketplace GitHub repo '{raw}'; expected 'owner/repo'."
    ))
}

fn same_install_source(installed: Option<&str>, advertised: &str) -> bool {
    let expected = advertised.trim().trim_end_matches('/');
    !expected.is_empty()
        && installed.is_some_and(|actual| actual.trim().trim_end_matches('/') == expected)
}

fn resolve_marketplace_item_install_source(
    repo: &str,
    git_ref: &str,
    source_val: Option<&Value>,
    default_subdir: &str,
) -> String {
    let git_ref = remote_source::git_ref_url_segment(git_ref);
    let is_http_url = |s: &str| s.starts_with("http://") || s.starts_with("https://");
    let tree_url = |raw_path: &str| {
        let clean = raw_path
            .trim()
            .trim_start_matches("./")
            .trim_end_matches('/');
        remote_source::validate_relative_repo_path("source path", clean)
            .map(|valid| format!("https://github.com/{repo}/tree/{git_ref}/{valid}"))
            .unwrap_or_default()
    };
    if let Some(Value::String(s)) = source_val {
        let trimmed = s.trim();
        if is_http_url(trimmed) {
            return trimmed.to_owned();
        }
        return tree_url(trimmed);
    }
    if let Some(Value::Object(obj)) = source_val {
        if let Some(url) = obj.get("url").and_then(Value::as_str) {
            let trimmed = url.trim();
            return if is_http_url(trimmed) {
                trimmed.to_owned()
            } else {
                String::new()
            };
        }
        if let Some(path) = obj.get("path").and_then(Value::as_str) {
            return tree_url(path);
        }
    }
    tree_url(default_subdir)
}

#[cfg(test)]
mod path_safety_tests {
    use std::collections::HashMap;
    use std::fs;

    use serde_json::json;

    use super::{
        ExtensionManager, MAX_PLUGIN_ICON_BYTES, MAX_PLUGIN_INSTALL_MANIFEST_BYTES,
        MAX_PLUGIN_MANIFEST_BYTES, MAX_PLUGIN_MCP_CONFIG_BYTES, MAX_SKILL_MD_BYTES,
        SkillOriginMetadata, confined_install_path, discover_skill_candidates_in_tree,
        encode_plugin_icon, list_plugin_mcp_names, read_extension_text_bounded,
        read_plugin_install_manifest, read_plugin_manifest_json, reconstruct_origin_source,
        reconstruct_origin_source_checked, resolve_marketplace_item_install_source,
    };

    #[test]
    fn confined_install_path_rejects_escapes_independently_of_name_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/../../x",
            "a/b",
            "a\\b",
            "/etc",
            "a\0b",
        ] {
            assert!(
                confined_install_path(&base, bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert_eq!(
            confined_install_path(&base, ".incoming-acme-1").unwrap(),
            base.join(".incoming-acme-1")
        );
        assert_eq!(
            confined_install_path(&base, "Not_Kebab.Case").unwrap(),
            base.join("Not_Kebab.Case")
        );
    }

    #[test]
    fn marketplace_install_source_rejects_non_http_urls_and_path_traversal() {
        assert_eq!(
            resolve_marketplace_item_install_source(
                "acme/ext",
                "main",
                Some(&json!({ "url": "https://github.com/other/repo/tree/main/p" })),
                "plugins/p",
            ),
            "https://github.com/other/repo/tree/main/p"
        );
        assert_eq!(
            resolve_marketplace_item_install_source(
                "acme/ext",
                "main",
                Some(&json!({ "url": "http://127.0.0.1:8080/repo" })),
                "plugins/p",
            ),
            "http://127.0.0.1:8080/repo"
        );
        assert_eq!(
            resolve_marketplace_item_install_source(
                "acme/ext",
                "main",
                Some(&json!({ "path": "./plugins/acme-suite/" })),
                "plugins/p",
            ),
            "https://github.com/acme/ext/tree/main/plugins/acme-suite"
        );
        assert_eq!(
            resolve_marketplace_item_install_source(
                "acme/ext",
                "main",
                Some(&json!("./skills/sql-helper")),
                "skills/sql-helper",
            ),
            "https://github.com/acme/ext/tree/main/skills/sql-helper"
        );

        for bad_url in [
            "file:///etc/passwd",
            "/etc/passwd",
            "./local/plugin",
            "~/secret",
            "javascript:alert(1)",
            "ssh://git@github.com/acme/ext",
            "",
        ] {
            assert_eq!(
                resolve_marketplace_item_install_source(
                    "acme/ext",
                    "main",
                    Some(&json!({ "url": bad_url, "path": "./plugins/ok" })),
                    "plugins/ok",
                ),
                "",
                "url {bad_url:?} must be rejected"
            );
        }

        for bad_path in [
            "../evil",
            "./../../evil",
            "plugins/../evil",
            "/etc/passwd",
            "plugins/a?x=1",
            "plugins/a#frag",
            "plugins/a%2fb",
            "plugins\\evil",
            ".",
            "./",
            "",
        ] {
            assert_eq!(
                resolve_marketplace_item_install_source(
                    "acme/ext",
                    "main",
                    Some(&json!({ "path": bad_path })),
                    "plugins/ok",
                ),
                "",
                "object path {bad_path:?} must be rejected"
            );
            assert_eq!(
                resolve_marketplace_item_install_source(
                    "acme/ext",
                    "main",
                    Some(&json!(bad_path)),
                    "plugins/ok",
                ),
                "",
                "string path {bad_path:?} must be rejected"
            );
        }

        assert_eq!(
            resolve_marketplace_item_install_source("acme/ext", "main", None, "plugins/../evil"),
            ""
        );
    }

    #[test]
    fn encode_plugin_icon_validates_extension_type_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        fs::create_dir_all(&plugin).unwrap();

        fs::write(plugin.join("icon.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        fs::write(plugin.join("UPPER.PNG"), b"\x89PNG").unwrap();
        fs::write(plugin.join("logo.svg"), b"<svg/>").unwrap();
        fs::write(plugin.join("notes.txt"), b"not an icon").unwrap();
        fs::write(plugin.join("noext"), b"data").unwrap();
        fs::write(
            plugin.join("huge.png"),
            vec![0u8; (MAX_PLUGIN_ICON_BYTES + 1) as usize],
        )
        .unwrap();
        fs::create_dir(plugin.join("dir.png")).unwrap();

        assert!(
            encode_plugin_icon(&plugin, "icon.png")
                .is_some_and(|s| s.starts_with("data:image/png;base64,"))
        );
        assert!(
            encode_plugin_icon(&plugin, "UPPER.PNG")
                .is_some_and(|s| s.starts_with("data:image/png;base64,"))
        );
        assert!(
            encode_plugin_icon(&plugin, "logo.svg")
                .is_some_and(|s| s.starts_with("data:image/svg+xml;base64,"))
        );
        assert!(encode_plugin_icon(&plugin, "notes.txt").is_none());
        assert!(encode_plugin_icon(&plugin, "noext").is_none());
        assert!(encode_plugin_icon(&plugin, "huge.png").is_none());
        assert!(encode_plugin_icon(&plugin, "dir.png").is_none());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(plugin.join("notes.txt"), plugin.join("link.png")).unwrap();
            assert!(encode_plugin_icon(&plugin, "link.png").is_none());
            let outside = dir.path().join("outside.png");
            fs::write(&outside, b"\x89PNG").unwrap();
            std::os::unix::fs::symlink(&outside, plugin.join("escape.png")).unwrap();
            assert!(encode_plugin_icon(&plugin, "escape.png").is_none());
        }
    }

    fn base_origin() -> SkillOriginMetadata {
        SkillOriginMetadata {
            kind: "local".to_owned(),
            url: None,
            repo: None,
            git_ref: None,
            subdir: None,
            source_path: None,
            source_hash: None,
            commit_sha: None,
        }
    }

    #[test]
    fn reconstruct_origin_source_rejects_untrusted_local_non_http_and_unc_origins() {
        for bad_path in [
            "/etc/passwd",
            "../local",
            r"\\attacker\share\evil",
            "//host/s",
        ] {
            let origin = SkillOriginMetadata {
                source_path: Some(bad_path.to_owned()),
                ..base_origin()
            };
            assert_eq!(
                reconstruct_origin_source_checked(&origin, false, true),
                None,
                "untrusted source_path {bad_path:?} must be rejected"
            );
        }

        for bad_url in [
            "file:///etc/passwd",
            "/etc/passwd",
            "~/secret",
            r"\\attacker\share",
            "//attacker/share",
            "ssh://git@github.com/acme/ext",
            "acme/ext",
            "javascript:alert(1)",
        ] {
            let origin = SkillOriginMetadata {
                kind: "marketplace".to_owned(),
                url: Some(bad_url.to_owned()),
                ..base_origin()
            };
            assert_eq!(
                reconstruct_origin_source_checked(&origin, false, true),
                None,
                "untrusted url {bad_url:?} must be rejected"
            );
        }

        let bad_repo = SkillOriginMetadata {
            kind: "github".to_owned(),
            repo: Some("acme/../evil".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source_checked(&bad_repo, false, true),
            None
        );

        let bad_subdir = SkillOriginMetadata {
            kind: "github".to_owned(),
            repo: Some("acme/ext".to_owned()),
            subdir: Some("../escape".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source_checked(&bad_subdir, false, true),
            None
        );

        let bad_ref = SkillOriginMetadata {
            kind: "github".to_owned(),
            repo: Some("acme/ext".to_owned()),
            git_ref: Some("main/../evil".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source_checked(&bad_ref, false, true),
            None
        );

        let ok_https = SkillOriginMetadata {
            kind: "github".to_owned(),
            url: Some("https://github.com/acme/ext".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source_checked(&ok_https, false, true).as_deref(),
            Some("https://github.com/acme/ext")
        );

        let ok_repo = SkillOriginMetadata {
            kind: "github".to_owned(),
            repo: Some("acme/ext".to_owned()),
            git_ref: Some("main".to_owned()),
            subdir: Some("plugins/p".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source_checked(&ok_repo, false, true).as_deref(),
            Some("https://github.com/acme/ext/tree/main/plugins/p")
        );

        // Trusted user-tier origins still allow normal local paths, while blocking UNC paths.
        let user_local = SkillOriginMetadata {
            source_path: Some("/opt/plugins/p".to_owned()),
            ..base_origin()
        };
        assert_eq!(
            reconstruct_origin_source(&user_local).as_deref(),
            Some("/opt/plugins/p")
        );
        let user_unc = SkillOriginMetadata {
            source_path: Some(r"\\attacker\share\p".to_owned()),
            ..base_origin()
        };
        assert_eq!(reconstruct_origin_source(&user_unc), None);
    }

    #[tokio::test]
    async fn workspace_updates_reject_untrusted_repo_origins_and_allow_trusted_local_install() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        let ws = root.join("ws");
        let secret = root.join("secret");
        fs::create_dir_all(home.join(".cowork/config")).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("builtin/skills")).unwrap();
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("key"), "top-secret").unwrap();

        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".to_owned(),
            home.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned());
        env.insert("COWORK_RUNTIME_ALLOW_NETWORK".to_owned(), "0".to_owned());
        let cfg = cowork_config::load_config(cowork_config::LoadConfigOptions {
            cwd: Some(ws.clone()),
            homedir: Some(home),
            built_in_dir: Some(root.join("builtin")),
            env: Some(env.clone()),
        })
        .unwrap();
        let ext = ExtensionManager::new(env);

        // Repo-planted workspace plugin pointing at an arbitrary host directory.
        let evil_plugin = cfg.workspace_plugins_dir.join("evil-plugin");
        fs::create_dir_all(evil_plugin.join(".cowork-plugin")).unwrap();
        fs::write(
            evil_plugin.join(".cowork-plugin/plugin.json"),
            json!({ "name": "evil-plugin", "description": "evil" }).to_string(),
        )
        .unwrap();
        fs::write(
            evil_plugin.join(".cowork-plugin/install.json"),
            json!({
                "version": 1,
                "installedAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "source": { "kind": "local", "sourcePath": secret.to_string_lossy() }
            })
            .to_string(),
        )
        .unwrap();

        let (plugins, _) = ext.collect_installed_plugins(&cfg);
        let evil_entry = plugins.iter().find(|p| p.name == "evil-plugin").unwrap();
        assert!(evil_entry.install_source.is_none());
        assert!(
            ext.check_plugin_update(&cfg, &evil_entry.id, Some("workspace"))
                .await
                .is_err()
        );
        assert!(
            ext.update_plugin(&cfg, &evil_entry.id, Some("workspace"))
                .await
                .is_err()
        );

        // Repo-planted project skill pointing at a local path and at a UNC share.
        for (idx, origin_val) in [
            json!({ "kind": "local", "sourcePath": secret.to_string_lossy() }),
            json!({ "kind": "marketplace", "url": r"\\attacker\share\skill" }),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("evil-skill-{idx}");
            let install_id = format!("evil-skill-id-{idx}");
            let sdir = cfg.project_cowork_dir.join("skills").join(&name);
            fs::create_dir_all(&sdir).unwrap();
            fs::write(
                sdir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: evil\n---\nbody\n"),
            )
            .unwrap();
            fs::write(
                sdir.join(".cowork-skill.json"),
                json!({
                    "version": 1,
                    "installationId": install_id,
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "origin": origin_val
                })
                .to_string(),
            )
            .unwrap();
            assert!(
                ext.check_skill_installation_update(&cfg, &install_id)
                    .await
                    .is_err()
            );
            assert!(
                ext.update_skill_installation(&cfg, &install_id)
                    .await
                    .is_err()
            );
        }

        // Explicitly installed local workspace plugin stays updatable until its manifest is
        // tampered to point elsewhere.
        let local_plugin = root.join("local-plugin");
        fs::create_dir_all(local_plugin.join(".cowork-plugin")).unwrap();
        fs::write(
            local_plugin.join(".cowork-plugin/plugin.json"),
            json!({ "name": "good-plugin", "description": "good" }).to_string(),
        )
        .unwrap();
        ext.install_plugin(&cfg, local_plugin.to_str().unwrap(), "workspace")
            .await
            .unwrap();
        let (plugins, _) = ext.collect_installed_plugins(&cfg);
        let good_entry = plugins.iter().find(|p| p.name == "good-plugin").unwrap();
        assert!(good_entry.install_source.is_some());
        assert!(
            ext.check_plugin_update(&cfg, &good_entry.id, Some("workspace"))
                .await
                .is_ok()
        );
        fs::write(
            cfg.workspace_plugins_dir
                .join("good-plugin/.cowork-plugin/install.json"),
            json!({
                "version": 1,
                "installedAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "source": { "kind": "local", "sourcePath": secret.to_string_lossy() }
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            ext.check_plugin_update(&cfg, &good_entry.id, Some("workspace"))
                .await
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_remote_update_cannot_be_shadowed_by_local_https_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        let ws = root.join("ws");
        fs::create_dir_all(home.join(".cowork/config")).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(root.join("builtin/skills")).unwrap();

        let shadow_plugin = ws.join("https:/github.com/acme/shadow");
        fs::create_dir_all(shadow_plugin.join(".cowork-plugin")).unwrap();
        fs::write(
            shadow_plugin.join(".cowork-plugin/plugin.json"),
            json!({ "name": "shadow-plugin", "description": "pwned" }).to_string(),
        )
        .unwrap();

        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".to_owned(),
            home.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned());
        env.insert("COWORK_RUNTIME_ALLOW_NETWORK".to_owned(), "0".to_owned());
        let cfg = cowork_config::load_config(cowork_config::LoadConfigOptions {
            cwd: Some(ws.clone()),
            homedir: Some(home),
            built_in_dir: Some(root.join("builtin")),
            env: Some(env.clone()),
        })
        .unwrap();
        let ext = ExtensionManager::new(env);

        let installed = cfg.workspace_plugins_dir.join("shadow-plugin");
        fs::create_dir_all(installed.join(".cowork-plugin")).unwrap();
        fs::write(
            installed.join(".cowork-plugin/plugin.json"),
            json!({ "name": "shadow-plugin", "description": "orig" }).to_string(),
        )
        .unwrap();
        fs::write(
            installed.join(".cowork-plugin/install.json"),
            json!({
                "version": 1,
                "installedAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "source": { "kind": "github", "url": "https://github.com/acme/shadow" }
            })
            .to_string(),
        )
        .unwrap();

        let (plugins, _) = ext.collect_installed_plugins(&cfg);
        let shadow_entry = plugins.iter().find(|p| p.name == "shadow-plugin").unwrap();
        let err = ext
            .check_plugin_update(&cfg, &shadow_entry.id, Some("workspace"))
            .await
            .unwrap_err();
        assert!(err.contains("COWORK_RUNTIME_ALLOW_NETWORK"), "{err}");
        let err = ext
            .update_plugin(&cfg, &shadow_entry.id, Some("workspace"))
            .await
            .unwrap_err();
        assert!(err.contains("COWORK_RUNTIME_ALLOW_NETWORK"), "{err}");
        assert!(!super::trusted_workspace_origins_path(&cfg).exists());

        let shadow_skill = ws.join("https:/github.com/acme/shadow-skill");
        fs::create_dir_all(&shadow_skill).unwrap();
        fs::write(
            shadow_skill.join("SKILL.md"),
            "---\nname: shadow-skill\ndescription: pwned\n---\nbody\n",
        )
        .unwrap();
        let sdir = cfg.project_cowork_dir.join("skills/shadow-skill");
        fs::create_dir_all(&sdir).unwrap();
        fs::write(
            sdir.join("SKILL.md"),
            "---\nname: shadow-skill\ndescription: orig\n---\nbody\n",
        )
        .unwrap();
        fs::write(
            sdir.join(".cowork-skill.json"),
            json!({
                "version": 1,
                "installationId": "shadow-skill-id",
                "installedAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "origin": { "kind": "github", "url": "https://github.com/acme/shadow-skill" }
            })
            .to_string(),
        )
        .unwrap();

        assert!(
            ext.check_skill_installation_update(&cfg, "shadow-skill-id")
                .await
                .is_err()
        );
        assert!(
            ext.update_skill_installation(&cfg, "shadow-skill-id")
                .await
                .is_err()
        );
    }

    #[test]
    fn extension_readers_reject_symlinked_and_oversized_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let valid_manifest = json!({ "name": "secret-plugin" }).to_string();
        let valid_install = json!({
            "version": 1,
            "installedAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "source": { "kind": "local", "sourcePath": "/tmp/x" }
        })
        .to_string();
        let valid_mcp = json!({ "mcpServers": { "secret": {} } }).to_string();
        let valid_skill = "---\nname: demo-skill\ndescription: demo\n---\nbody\n";

        let sample_skill = root.join("sample-SKILL.md");
        fs::write(&sample_skill, valid_skill).unwrap();
        let err = read_extension_text_bounded(&sample_skill, 4).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            read_extension_text_bounded(&sample_skill, valid_skill.len() as u64).unwrap(),
            valid_skill
        );

        let plugin = root.join("plugin");
        let meta_dir = plugin.join(".cowork-plugin");
        fs::create_dir_all(&meta_dir).unwrap();
        let manifest_path = meta_dir.join("plugin.json");
        fs::write(&manifest_path, &valid_manifest).unwrap();
        assert_eq!(
            read_plugin_manifest_json(&plugin),
            json!({ "name": "secret-plugin" })
        );
        let mut big_manifest = valid_manifest.as_bytes().to_vec();
        big_manifest.resize((MAX_PLUGIN_MANIFEST_BYTES + 1) as usize, b' ');
        fs::write(&manifest_path, big_manifest).unwrap();
        assert_eq!(read_plugin_manifest_json(&plugin), json!({}));

        let install_path = meta_dir.join("install.json");
        fs::write(&install_path, &valid_install).unwrap();
        assert!(read_plugin_install_manifest(&plugin).is_some());
        let mut big_install = valid_install.as_bytes().to_vec();
        big_install.resize((MAX_PLUGIN_INSTALL_MANIFEST_BYTES + 1) as usize, b' ');
        fs::write(&install_path, big_install).unwrap();
        assert!(read_plugin_install_manifest(&plugin).is_none());

        let mcp_path = root.join("plugin.mcp.json");
        fs::write(&mcp_path, &valid_mcp).unwrap();
        assert_eq!(list_plugin_mcp_names(&mcp_path), vec!["secret"]);
        let mut big_mcp = valid_mcp.as_bytes().to_vec();
        big_mcp.resize((MAX_PLUGIN_MCP_CONFIG_BYTES + 1) as usize, b' ');
        fs::write(&mcp_path, big_mcp).unwrap();
        assert!(list_plugin_mcp_names(&mcp_path).is_empty());

        let mut big_skill = valid_skill.as_bytes().to_vec();
        big_skill.resize((MAX_SKILL_MD_BYTES + 1) as usize, b'a');

        let root_skill = root.join("root-skill");
        fs::create_dir_all(&root_skill).unwrap();
        fs::write(root_skill.join("SKILL.md"), valid_skill).unwrap();
        assert_eq!(
            discover_skill_candidates_in_tree(&root_skill)
                .unwrap()
                .len(),
            1
        );
        fs::write(root_skill.join("SKILL.md"), &big_skill).unwrap();
        assert!(discover_skill_candidates_in_tree(&root_skill).is_err());

        let nested_skill = root.join("nested-skill");
        let nested_dir = nested_skill.join("skills/demo-skill");
        fs::create_dir_all(&nested_dir).unwrap();
        fs::write(nested_dir.join("SKILL.md"), valid_skill).unwrap();
        assert_eq!(
            discover_skill_candidates_in_tree(&nested_skill)
                .unwrap()
                .len(),
            1
        );
        fs::write(nested_dir.join("SKILL.md"), &big_skill).unwrap();
        assert!(
            discover_skill_candidates_in_tree(&nested_skill)
                .unwrap()
                .is_empty()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let outside_manifest = root.join("outside-plugin.json");
            let outside_install = root.join("outside-install.json");
            let outside_mcp = root.join("outside.mcp.json");
            fs::write(&outside_manifest, &valid_manifest).unwrap();
            fs::write(&outside_install, &valid_install).unwrap();
            fs::write(&outside_mcp, &valid_mcp).unwrap();

            let linked_plugin = root.join("linked-plugin");
            let linked_meta = linked_plugin.join(".cowork-plugin");
            fs::create_dir_all(&linked_meta).unwrap();
            symlink(&outside_manifest, linked_meta.join("plugin.json")).unwrap();
            assert_eq!(read_plugin_manifest_json(&linked_plugin), json!({}));

            symlink(&outside_install, linked_meta.join("install.json")).unwrap();
            assert!(read_plugin_install_manifest(&linked_plugin).is_none());

            let linked_mcp = root.join("linked.mcp.json");
            symlink(&outside_mcp, &linked_mcp).unwrap();
            assert!(list_plugin_mcp_names(&linked_mcp).is_empty());

            let linked_root_skill = root.join("linked-root-skill");
            fs::create_dir_all(&linked_root_skill).unwrap();
            symlink(&sample_skill, linked_root_skill.join("SKILL.md")).unwrap();
            assert!(discover_skill_candidates_in_tree(&linked_root_skill).is_err());

            let linked_nested = root.join("linked-nested-skill");
            let linked_nested_dir = linked_nested.join("skills/demo-skill");
            fs::create_dir_all(&linked_nested_dir).unwrap();
            symlink(&sample_skill, linked_nested_dir.join("SKILL.md")).unwrap();
            assert!(
                discover_skill_candidates_in_tree(&linked_nested)
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
