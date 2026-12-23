//! The built-in Office and PDF skills replace the ones that the app used to install from its
//! marketplace, and nothing that a user wrote, installed, or turned on.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use axum::{Json, Router, routing::get};
use cowork_config::{AgentConfig, LoadConfigOptions, load_config};
use cowork_harness::extensions::ExtensionManager;
use cowork_harness::resolve_turn_references;
use cowork_tools::{SkillScope, discover_skills_for_config};
use serde_json::{Value, json};
use tokio::net::TcpListener;

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    cfg: AgentConfig,
}

fn write_skill(root: &Path, name: &str, body: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: About {name}\n---\n{body}\n"),
    )
    .unwrap();
    dir
}

/// `built_in` names the skills that ship with the app.
fn fixture(built_in: &[&str]) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (root.join("home"), root.join("ws"));
    fs::create_dir_all(home.join(".cowork/config")).unwrap();
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(root.join("builtin/skills")).unwrap();
    for name in built_in {
        write_skill(&root.join("builtin/skills"), name, "built-in tools");
    }
    let env = HashMap::from([
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        (
            "COWORK_HOME_OVERRIDE".to_owned(),
            home.join(".cowork").to_string_lossy().into_owned(),
        ),
        ("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned()),
    ]);
    let cfg = load_config(LoadConfigOptions {
        cwd: Some(ws),
        homedir: Some(home.clone()),
        built_in_dir: Some(root.join("builtin")),
        env: Some(env),
    })
    .unwrap();
    Fixture {
        _tmp: tmp,
        home,
        cfg,
    }
}

impl Fixture {
    fn install_plugin(&self, name: &str, repo: &str, skills: &[&str]) {
        let dir = self.home.join(".cowork/plugins").join(name);
        fs::create_dir_all(dir.join(".cowork-plugin")).unwrap();
        fs::write(
            dir.join(".cowork-plugin/plugin.json"),
            json!({ "name": name, "version": "1.0.0", "description": "x" }).to_string(),
        )
        .unwrap();
        fs::write(
            dir.join(".cowork-plugin/install.json"),
            json!({ "version": 1, "source": { "kind": "github", "repo": repo } }).to_string(),
        )
        .unwrap();
        for skill in skills {
            write_skill(&dir.join("skills"), skill, "soffice and python");
        }
    }

    fn names(&self) -> Vec<String> {
        discover_skills_for_config(&self.cfg).into_keys().collect()
    }

    fn state(&self, id: &str) -> (String, Option<String>) {
        let entry = ExtensionManager::new(HashMap::new())
            .collect_skill_installations(&self.cfg)
            .into_iter()
            .find(|i| i.installation_id == id)
            .unwrap_or_else(|| panic!("{id} is listed"));
        (entry.state, entry.shadowed_by_installation_id)
    }
}

const BUILT_IN: [&str; 4] = ["documents", "pdfs", "presentations", "spreadsheets"];
const OLD: [&str; 4] = ["documents", "pdf", "presentations", "spreadsheets"];
const MARKETPLACE: &str = "mweinbach/cowork-skills-plugins";

#[test]
fn an_existing_marketplace_plugin_gives_way_to_the_built_in_skills() {
    let f = fixture(&BUILT_IN);
    f.install_plugin(
        "workspace-tools",
        MARKETPLACE,
        &[OLD.as_slice(), &["charts"]].concat(),
    );

    // Only the four replaced skills go; anything else in the plugin stays.
    let mut expected: Vec<&str> = BUILT_IN.to_vec();
    expected.push("workspace-tools:charts");
    assert_eq!(f.names(), expected);

    // The catalog and the files keep the old ones, so that a user can see what happened.
    let old = "plugin:user:workspace-tools:pdf";
    assert_eq!(
        f.state(old),
        ("shadowed".to_owned(), Some("built-in:pdfs".to_owned()))
    );
    assert_eq!(f.state("built-in:pdfs").0, "effective");
    assert!(
        f.home
            .join(".cowork/plugins/workspace-tools/skills/pdf/SKILL.md")
            .is_file()
    );

    // Old names in messages lead to the new skill.
    let skills = discover_skills_for_config(&f.cfg);
    let found = resolve_turn_references("@workspace-tools:pdf merge these", &[], &skills);
    assert_eq!(found.injected_skill_names, ["pdfs"]);

    // Turning the old skill on by hand brings it back.
    ExtensionManager::new(HashMap::new())
        .set_skill_installation_enabled(&f.cfg, old, true)
        .unwrap();
    assert_eq!(f.state(old).0, "effective");
    assert!(f.names().contains(&"workspace-tools:pdf".to_owned()));
    assert!(!f.names().contains(&"workspace-tools:documents".to_owned()));
}

#[test]
fn skills_from_the_user_or_other_sources_are_kept() {
    let f = fixture(&BUILT_IN);
    f.install_plugin("workspace-tools", "someone/fork", &["documents"]);
    f.install_plugin("office-kit", MARKETPLACE, &["documents"]);
    let global = f.home.join(".cowork/skills");
    write_skill(&global, "documents", "my own rules");
    // The app itself installed this one before it had a marketplace.
    let old = write_skill(&global, "spreadsheets", "soffice and python");
    fs::write(
        old.join(".cowork-skill.json"),
        json!({
            "version": 1,
            "installationId": "bootstrap-spreadsheets",
            "installedAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "origin": { "kind": "bootstrap" }
        })
        .to_string(),
    )
    .unwrap();

    let skills = discover_skills_for_config(&f.cfg);
    assert!(skills.contains_key("workspace-tools:documents"));
    assert!(skills.contains_key("office-kit:documents"));
    assert_eq!(skills["documents"].scope, SkillScope::Global);
    assert_eq!(skills["spreadsheets"].scope, SkillScope::Bundled);
    assert_eq!(
        f.state("bootstrap-spreadsheets").1.as_deref(),
        Some("built-in:spreadsheets")
    );
    assert_eq!(f.state("built-in:spreadsheets").0, "effective");
}

#[test]
fn an_old_skill_stays_until_its_successor_is_there() {
    let f = fixture(&["documents"]);
    f.install_plugin("workspace-tools", MARKETPLACE, &OLD);
    assert_eq!(
        f.names(),
        [
            "documents",
            "workspace-tools:pdf",
            "workspace-tools:presentations",
            "workspace-tools:spreadsheets"
        ]
    );
}

/// Serves a marketplace with `workspace-tools` and one more plugin, for every repository.
async fn marketplace() -> ExtensionManager {
    let app = Router::new().route(
        "/{*path}",
        get(|| async {
            Json(json!({
                "name": "cowork-personal",
                "plugins": [
                    { "name": "workspace-tools", "sourceHash": "sha256:new" },
                    { "name": "charts", "sourceHash": "sha256:new" },
                ],
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    ExtensionManager::new(HashMap::from([
        ("COWORK_GITHUB_API_BASE_URL".to_owned(), url.clone()),
        ("COWORK_GITHUB_RAW_BASE_URL".to_owned(), url),
    ]))
}

async fn plugins(manager: &ExtensionManager, f: &Fixture) -> Value {
    let catalog = manager.read_plugins_catalog(&f.cfg, false).await.unwrap();
    serde_json::to_value(catalog).unwrap()
}

fn offered(catalog: &Value) -> Vec<&str> {
    let offers = catalog["availablePlugins"].as_array().unwrap();
    offers.iter().map(|p| p["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_plugin_that_is_built_in_is_not_offered() {
    let manager = marketplace().await;
    let f = fixture(&BUILT_IN);
    assert_eq!(offered(&plugins(&manager, &f).await), ["charts"]);

    // The details of the marketplace still list it, and say why it cannot be installed there.
    let detail = manager.read_marketplace_detail(&f.cfg, MARKETPLACE).await;
    let detail = serde_json::to_value(detail.unwrap()).unwrap();
    assert_eq!(detail["plugins"][0]["name"], "workspace-tools");
    assert_eq!(detail["plugins"][0]["builtIn"], true);
    assert!(detail["plugins"][1].get("builtIn").is_none());

    let f = fixture(&["documents"]);
    assert_eq!(
        offered(&plugins(&manager, &f).await),
        ["workspace-tools", "charts"]
    );
}

#[tokio::test]
async fn an_installed_plugin_names_its_built_in_skills_and_needs_no_update() {
    let manager = marketplace().await;
    let f = fixture(&BUILT_IN);
    f.install_plugin("workspace-tools", MARKETPLACE, &OLD);
    let install = f
        .home
        .join(".cowork/plugins/workspace-tools/.cowork-plugin/install.json");
    fs::write(
        &install,
        json!({
            "version": 1,
            "installedAt": "2026-06-22T00:00:00Z",
            "updatedAt": "2026-06-22T00:00:00Z",
            "source": { "kind": "github", "repo": MARKETPLACE },
            "sourceHash": "sha256:old",
        })
        .to_string(),
    )
    .unwrap();

    let catalog = plugins(&manager, &f).await;
    let plugin = &catalog["plugins"][0];
    let replaced: Vec<&str> = plugin["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| skill["replacedBy"].as_str().unwrap())
        .collect();
    assert_eq!(replaced, BUILT_IN);
    assert_eq!(plugin["latestSourceHash"], "sha256:new");
    assert_eq!(plugin["updateAvailable"], false);
    assert_eq!(offered(&catalog), ["charts"]);

    // With an old skill turned on by hand, the plugin is in use again.
    ExtensionManager::new(HashMap::new())
        .set_skill_installation_enabled(&f.cfg, "plugin:user:workspace-tools:pdf", true)
        .unwrap();
    let catalog = plugins(&manager, &f).await;
    let plugin = &catalog["plugins"][0];
    assert!(plugin["skills"][1].get("replacedBy").is_none());
    assert_eq!(plugin["updateAvailable"], true);
}
