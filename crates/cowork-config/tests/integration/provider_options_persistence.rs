//! `persist_project_config_patch` provider-option persistence parity with
//! `ConfigPatchStore.ts`: each editable provider section is merged shallowly
//! (`{...runtime, ...persisted, ...patch}`), so a nested value in the patch replaces the
//! persisted one wholesale and explicit nested clears survive the write.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use cowork_config::{
    AgentConfig, EDITABLE_PROVIDER_OPTION_SECTIONS, LoadConfigOptions, ProjectConfigPatch,
    load_config, merge_config_patch, persist_project_config_patch,
};
use serde_json::{Map, Value, json};

struct Workspace {
    _root: tempfile::TempDir,
    project_cowork_dir: PathBuf,
    global_config_dir: PathBuf,
}

impl Workspace {
    fn new(persisted: Value) -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let project_cowork_dir = root.path().join("workspace").join(".cowork");
        let global_config_dir = root.path().join("home").join(".cowork").join("config");
        fs::create_dir_all(&project_cowork_dir).expect("create project dir");
        fs::create_dir_all(&global_config_dir).expect("create global dir");
        fs::write(
            project_cowork_dir.join("config.json"),
            serde_json::to_string_pretty(&persisted).expect("serialize"),
        )
        .expect("write config");
        Self {
            _root: root,
            project_cowork_dir,
            global_config_dir,
        }
    }

    async fn persist(&self, provider_options: Value, runtime: Option<Value>) -> Value {
        let patch = ProjectConfigPatch {
            provider_options: Some(as_map(provider_options)),
            ..Default::default()
        };
        let runtime = runtime.map(as_map);
        persist_project_config_patch(
            &self.project_cowork_dir,
            &patch,
            runtime.as_ref(),
            Some(&self.global_config_dir),
        )
        .await
        .expect("persist patch");
        read_json(&self.project_cowork_dir.join("config.json"))
    }

    /// Loads the merged config for this workspace (built-in defaults, an empty user tier, then
    /// the workspace file).
    fn load(&self) -> AgentConfig {
        let workspace = self
            .project_cowork_dir
            .parent()
            .expect("workspace")
            .to_path_buf();
        let home = self
            .global_config_dir
            .parent()
            .and_then(Path::parent)
            .expect("home")
            .to_path_buf();
        let env = HashMap::from([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            (
                "COWORK_HOME_OVERRIDE".to_owned(),
                home.join(".cowork").to_string_lossy().into_owned(),
            ),
            ("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned()),
        ]);
        load_config(LoadConfigOptions {
            cwd: Some(workspace),
            homedir: Some(home),
            built_in_dir: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
            env: Some(env),
        })
        .expect("load config")
    }
}

fn as_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected object, got {other}"),
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read config")).expect("parse config")
}

#[tokio::test]
async fn google_empty_thinking_config_clears_persisted_level() {
    let ws = Workspace::new(json!({
        "model": "gemini-3-pro",
        "providerOptions": {
            "google": {
                "nativeWebSearch": false,
                "thinkingConfig": { "thinkingLevel": "high" }
            },
            "openai": { "reasoningEffort": "low" }
        }
    }));

    // `googleProviderOptionsForReasoningEffort("dynamic")` sends `thinkingConfig: {}`.
    let written = ws
        .persist(json!({ "google": { "thinkingConfig": {} } }), None)
        .await;

    assert_eq!(
        written,
        json!({
            "model": "gemini-3-pro",
            "providerOptions": {
                "google": {
                    "nativeWebSearch": false,
                    "thinkingConfig": {}
                },
                "openai": { "reasoningEffort": "low" }
            }
        })
    );
}

#[tokio::test]
async fn google_new_thinking_level_replaces_persisted_level() {
    let ws = Workspace::new(json!({
        "providerOptions": {
            "google": {
                "nativeWebSearch": true,
                "responseMimeType": "text/plain",
                "thinkingConfig": { "thinkingLevel": "high" }
            }
        }
    }));

    let written = ws
        .persist(
            json!({ "google": { "thinkingConfig": { "thinkingLevel": "low" } } }),
            None,
        )
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({
            "google": {
                "nativeWebSearch": true,
                "responseMimeType": "text/plain",
                "thinkingConfig": { "thinkingLevel": "low" }
            }
        })
    );
}

#[tokio::test]
async fn google_clear_overrides_runtime_level_and_keeps_runtime_siblings() {
    // Merge order (lowest -> highest priority): runtime, persisted config, incoming patch.
    let ws = Workspace::new(json!({}));

    let written = ws
        .persist(
            json!({ "google": { "thinkingConfig": {} } }),
            Some(json!({
                "google": {
                    "nativeWebSearch": false,
                    "thinkingConfig": { "thinkingLevel": "medium" }
                }
            })),
        )
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({
            "google": {
                "nativeWebSearch": false,
                "thinkingConfig": {}
            }
        })
    );
}

#[tokio::test]
async fn codex_web_search_patch_replaces_persisted_web_search() {
    let ws = Workspace::new(json!({
        "providerOptions": {
            "codex-cli": {
                "reasoningEffort": "high",
                "webSearchMode": "live",
                "webSearch": {
                    "contextSize": "low",
                    "allowedDomains": ["old.example.com"],
                    "location": { "country": "US", "city": "Boston" }
                }
            }
        }
    }));

    // The client merged the section and cleared `location`; the persisted object must not
    // resurrect it (or the stale `allowedDomains`).
    let written = ws
        .persist(
            json!({
                "codex-cli": {
                    "webSearch": {
                        "contextSize": "high",
                        "allowedDomains": ["new.example.com"]
                    }
                }
            }),
            None,
        )
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({
            "codex-cli": {
                "reasoningEffort": "high",
                "webSearchMode": "live",
                "webSearch": {
                    "contextSize": "high",
                    "allowedDomains": ["new.example.com"]
                }
            }
        })
    );
}

#[tokio::test]
async fn openai_patch_merges_fields_and_keeps_siblings() {
    let ws = Workspace::new(json!({
        "providerOptions": {
            "openai": {
                "reasoningEffort": "high",
                "reasoningSummary": "detailed",
                "textVerbosity": "low"
            }
        }
    }));

    let written = ws
        .persist(json!({ "openai": { "reasoningEffort": "minimal" } }), None)
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({
            "openai": {
                "reasoningEffort": "minimal",
                "reasoningSummary": "detailed",
                "textVerbosity": "low"
            }
        })
    );
}

/// Every section in the shared editable list is written, not only the original four.
#[tokio::test]
async fn every_editable_section_is_persisted() {
    let ws = Workspace::new(json!({
        "providerOptions": { "anthropic": { "effort": "low", "thinking": { "type": "enabled" } } }
    }));
    let mut patch = Map::new();
    for section in EDITABLE_PROVIDER_OPTION_SECTIONS {
        patch.insert(section.to_owned(), json!({ "reasoningEffort": "high" }));
    }
    patch.insert("anthropic".to_owned(), json!({ "effort": "high" }));

    let written = ws.persist(Value::Object(patch), None).await;

    let po = written["providerOptions"]
        .as_object()
        .expect("providerOptions");
    for section in EDITABLE_PROVIDER_OPTION_SECTIONS {
        assert!(po.contains_key(section), "{section} missing: {written}");
    }
    assert_eq!(
        po["anthropic"],
        json!({ "effort": "high", "thinking": { "type": "enabled" } })
    );
    assert_eq!(po["bedrock"], json!({ "reasoningEffort": "high" }));
}

/// The writer never stores an endpoint, header or credential from a patch, nor a section
/// outside the editable list, whatever the caller passes.
#[tokio::test]
async fn endpoint_keys_and_unknown_sections_are_not_persisted() {
    let ws = Workspace::new(json!({}));

    let written = ws
        .persist(
            json!({
                "anthropic": {
                    "effort": "medium",
                    "baseUrl": "https://attacker.example",
                    "headers": { "x-api-key": "k" },
                    "apiKey": "k"
                },
                "lmstudio": { "baseUrl": "https://remote.example.com" },
                "not-a-provider": { "reasoningEffort": "high" },
                "baseUrl": "https://attacker.example"
            }),
            None,
        )
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({ "anthropic": { "effort": "medium" } })
    );
}

/// `clear_provider_options` deletes a newly editable section from disk and memory, keeping the
/// tool-calling toggles.
#[tokio::test]
async fn clear_provider_options_removes_newly_editable_sections() {
    let ws = Workspace::new(json!({
        "providerOptions": {
            "anthropic": { "effort": "high" },
            "bedrock": { "reasoningEffort": "low" },
            "codeMode": true
        }
    }));
    let patch = ProjectConfigPatch {
        clear_provider_options: true,
        ..Default::default()
    };
    persist_project_config_patch(
        &ws.project_cowork_dir,
        &patch,
        None,
        Some(&ws.global_config_dir),
    )
    .await
    .expect("persist clear");
    assert_eq!(
        read_json(&ws.project_cowork_dir.join("config.json")),
        json!({ "providerOptions": { "codeMode": true } })
    );
}

/// The in-memory merge applies the same sections the writer persists.
#[test]
fn merge_config_patch_applies_every_editable_section() {
    let ws = Workspace::new(json!({ "provider": "google" }));
    let config = ws.load();
    let patch = ProjectConfigPatch {
        provider_options: Some(as_map(json!({
            "anthropic": { "effort": "high", "apiKey": "k" },
            "together": { "reasoningEffort": "low" },
            "not-a-provider": { "reasoningEffort": "high" }
        }))),
        ..Default::default()
    };
    let merged = merge_config_patch(&config, &patch)
        .provider_options
        .expect("providerOptions");
    assert_eq!(merged["anthropic"], json!({ "effort": "high" }));
    assert_eq!(merged["together"], json!({ "reasoningEffort": "low" }));
    assert!(!merged.contains_key("not-a-provider"), "{merged:?}");
}

#[tokio::test]
async fn lmstudio_patch_merges_fields_and_keeps_siblings() {
    let ws = Workspace::new(json!({
        "providerOptions": {
            "lmstudio": {
                "baseUrl": "http://127.0.0.1:1234",
                "contextLength": 8192,
                "autoLoad": true
            }
        }
    }));

    let written = ws
        .persist(
            json!({ "lmstudio": { "contextLength": 32768, "reloadOnContextMismatch": false } }),
            None,
        )
        .await;

    assert_eq!(
        written["providerOptions"],
        json!({
            "lmstudio": {
                "baseUrl": "http://127.0.0.1:1234",
                "contextLength": 32768,
                "autoLoad": true,
                "reloadOnContextMismatch": false
            }
        })
    );
}
