//! Older skills for Office files and PDFs that the built-in ones replace.
//!
//! They came from the `workspace-tools` marketplace plugin, or from the runtime before that. That
//! plugin stays in the marketplace for older Cowork versions, which run its scripts with LibreOffice
//! and Python. Nothing is deleted: a replaced skill is only left out while its built-in successor is
//! available. An explicit `true` for one in `plugins.json` brings it back, and
//! skills that a user wrote or installed from elsewhere are never affected.

use std::path::Path;

use cowork_config::AgentConfig;
use cowork_mcp::{DiscoveredPluginRoot, PluginOverridesFile, PluginScope};
use serde_json::Value;

use crate::interactive::read_confined_text_file;

const PLUGIN: &str = "workspace-tools";
const MARKETPLACE_REPO: &str = "mweinbach/cowork-skills-plugins";
const RUNTIME_BOOTSTRAP: &str = "codex-primary-runtime";
const REPLACED: [(&str, &str); 4] = [
    ("documents", "documents"),
    ("pdf", "pdfs"),
    ("presentations", "presentations"),
    ("spreadsheets", "spreadsheets"),
];

fn successor(name: &str) -> Option<&'static str> {
    REPLACED
        .iter()
        .find(|(old, _)| *old == name)
        .map(|(_, new)| *new)
}

/// The built-in skill for a name saved before the change, such as `workspace-tools:pdf` in an
/// agent profile or an old message.
pub fn current_skill_name(name: &str) -> Option<&'static str> {
    let (plugin, skill) = name.split_once(':')?;
    if plugin.eq_ignore_ascii_case(PLUGIN) {
        successor(&skill.to_ascii_lowercase())
    } else {
        None
    }
}

fn built_in(config: &AgentConfig, name: &str) -> Option<&'static str> {
    let new = successor(name)?;
    let dir = config.built_in_dir.join("skills");
    let available = config.skills_dirs.contains(&dir) && dir.join(new).join("SKILL.md").is_file();
    available.then_some(new)
}

fn read_json(root: &Path, file: &str) -> Option<Value> {
    let root = cowork_config::canonicalize_sync(root);
    serde_json::from_str(&read_confined_text_file(&root, &root.join(file)).ok()?).ok()
}

/// The built-in skill that replaces `skill` of an installed plugin, or `None` to keep it.
pub fn plugin_skill_replacement(
    config: &AgentConfig,
    plugin: &DiscoveredPluginRoot,
    overrides: &PluginOverridesFile,
    skill: &str,
) -> Option<&'static str> {
    if plugin.scope != PluginScope::User {
        return None;
    }
    let new = built_in(config, skill)?;
    let key = cowork_mcp::plugin_skill_override_key(&plugin.id, skill);
    if overrides.skills.get(&key).is_some_and(|o| o.enabled) {
        return None;
    }
    let install = read_json(&plugin.root_dir, ".cowork-plugin/install.json")?;
    let from_marketplace = plugin.id == PLUGIN
        && install["source"]["repo"]
            .as_str()
            .is_some_and(|repo| repo.eq_ignore_ascii_case(MARKETPLACE_REPO));
    let from_runtime = install["bootstrap"]["name"] == RUNTIME_BOOTSTRAP;
    (from_marketplace || from_runtime).then_some(new)
}

/// Whether the built-in skills cover everything in a plugin that a marketplace offers.
pub fn marketplace_plugin_is_built_in(config: &AgentConfig, repo: &str, plugin: &str) -> bool {
    plugin == PLUGIN
        && repo.eq_ignore_ascii_case(MARKETPLACE_REPO)
        && REPLACED
            .iter()
            .all(|(old, _)| built_in(config, old).is_some())
}

/// The built-in skill that replaces one the app itself once put in `~/.cowork/skills`.
pub fn global_skill_replacement(
    config: &AgentConfig,
    skill_dir: &Path,
    skill: &str,
) -> Option<&'static str> {
    let new = built_in(config, skill)?;
    let manifest = read_json(skill_dir, ".cowork-skill.json")?;
    let id = manifest["installationId"].as_str()?;
    let ours = manifest["origin"]["kind"] == "bootstrap"
        && (id == format!("bootstrap-{skill}")
            || id == format!("bootstrap-{RUNTIME_BOOTSTRAP}-{skill}"));
    ours.then_some(new)
}
