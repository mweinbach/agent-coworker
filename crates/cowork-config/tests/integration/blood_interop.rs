//! The Blood port (`blood/config`) and this crate read and change the same JSON files.
//!
//! `fixtures/interop` holds what each build writes for the same changes.
//! `blood/config/src/interop_tests.blood` makes those changes in Blood and reads `rust/`. Set
//! `COWORK_WRITE_INTEROP_FIXTURE=1` to write `rust/` again.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use cowork_config::*;
use serde_json::{Value, json};

const LM_STUDIO: &str = "http://127.0.0.1:1234";

fn fixtures(build: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(build)
}

struct Home {
    dir: tempfile::TempDir,
    paths: AiCoworkerPaths,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = get_ai_coworker_paths(Some(dir.path()), &HashMap::new());
        ensure_ai_coworker_home(&paths).unwrap();
        Self { dir, paths }
    }

    fn project_cowork(&self) -> PathBuf {
        self.dir.path().join("work/.cowork")
    }

    /// Where each fixture belongs.
    fn files(&self) -> [(&'static str, PathBuf); 6] {
        let config = &self.paths.config_dir;
        [
            ("connections.json", self.paths.connections_file.clone()),
            ("custom-models.json", config.join("custom-models.json")),
            (
                "model-preferences.json",
                config.join("model-preferences.json"),
            ),
            (
                "discovery-cache.json",
                model_discovery_cache_path(&self.paths, ProviderName::Lmstudio, Some(LM_STUDIO)),
            ),
            ("user-config.json", config.join("config.json")),
            (
                "workspace-config.json",
                self.project_cowork().join("config.json"),
            ),
        ]
    }

    fn with_files_of(build: &str) -> Self {
        let home = Self::new();
        for (name, path) in home.files() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::copy(fixtures(build).join(name), path).unwrap();
        }
        home
    }

    async fn save_patch(&self, patch: ProjectConfigPatch) {
        persist_project_config_patch(
            &self.project_cowork(),
            &patch,
            None,
            Some(&self.paths.config_dir),
        )
        .await
        .unwrap();
    }

    fn project_config(&self) -> Value {
        read_json(&self.project_cowork().join("config.json"))
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// `v` with every time replaced, because the two builds ran at different times.
fn without_times(v: Value) -> Value {
    match v {
        Value::Object(members) => members
            .into_iter()
            .map(|(key, value)| {
                let is_time = key == "updatedAt" || key == "expiresAt";
                let value = if is_time {
                    json!("some time")
                } else {
                    without_times(value)
                };
                (key, value)
            })
            .collect(),
        Value::Array(items) => items.into_iter().map(without_times).collect(),
        other => other,
    }
}

fn connection(service: ProviderName, mode: ConnectionMode) -> StoredConnection {
    StoredConnection {
        service,
        mode,
        method_id: None,
        api_key: None,
        values: None,
        updated_at: "2026-04-17T12:00:00.000Z".to_string(),
    }
}

#[test]
fn both_builds_write_the_same_files() {
    for (name, _) in Home::new().files() {
        let blood = without_times(read_json(&fixtures("blood").join(name)));
        let rust = without_times(read_json(&fixtures("rust").join(name)));
        assert_eq!(blood, rust, "{name}");
    }
}

#[tokio::test]
async fn reads_and_changes_what_blood_wrote() {
    let home = Home::with_files_of("blood");
    let paths = &home.paths;

    let store = read_connection_store_for_update_sync(paths).unwrap();
    assert_eq!(store.services.len(), 3);
    let openai = get_saved_provider_api_key(home.dir.path(), ProviderName::Openai).unwrap();
    assert_eq!(openai.as_deref(), Some("openai-test-key"));
    let values = store.services[&ProviderName::Bedrock]
        .values
        .clone()
        .unwrap();
    assert_eq!(values["note"], "a \"quoted\" \\ line\nand é 🦀");
    let store = remove_provider_connection(paths, ProviderName::Google)
        .await
        .unwrap();
    assert_eq!(store.services.len(), 2);
    assert_eq!(
        store.tool_api_keys.unwrap().exa.as_deref(),
        Some("exa-test-key")
    );

    upsert_custom_model(paths, ProviderName::Openai, "b-model")
        .await
        .unwrap();
    let custom = read_custom_model_store_sync(paths).unwrap();
    let ids: Vec<_> = custom.providers[&ProviderName::Openai]
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ids, ["a-model", "b-model", "org/modèle:1"]);

    let google = |model| {
        read_model_compaction_mode_for_root_sync(&paths.root_dir, ProviderName::Google, model)
    };
    assert_eq!(google("flash"), ModelCompactionMode::Auto);
    let off = [ModelPreferenceUpdate {
        id: "gpt-a".to_string(),
        enabled: false,
    }];
    set_model_preferences(paths, ProviderName::Openai, &off)
        .await
        .unwrap();
    assert_eq!(google("flash"), ModelCompactionMode::Auto);
    let preferences = read_model_preferences_store_sync(paths).unwrap();
    let enabled: Vec<_> = preferences.providers[&ProviderName::Openai]
        .iter()
        .map(|m| m.enabled)
        .collect();
    assert_eq!(enabled, [Some(false), Some(false)]);

    let cache =
        read_model_discovery_cache_sync(paths, ProviderName::Lmstudio, Some(LM_STUDIO)).unwrap();
    assert_eq!(cache.models[0].display_name, "Ornith");
    assert!(cache.expires_at.is_some());

    home.save_patch(ProjectConfigPatch {
        enable_mcp: Some(true),
        clear_tool_output_overflow_chars: true,
        ..Default::default()
    })
    .await;
    let mut expected = read_json(&fixtures("blood").join("workspace-config.json"));
    let members = expected.as_object_mut().unwrap();
    members.insert("enableMcp".to_string(), json!(true));
    assert_eq!(members.remove("toolOutputOverflowChars"), Some(Value::Null));
    assert_eq!(home.project_config(), expected);
}

/// `blood/config/src/file_lock_tests.blood` checks the same name, so both builds take the same lock.
#[cfg(unix)]
#[test]
fn file_lock_names_match_blood() {
    let path = lock_database_path_for(Path::new("/No-Such-Dir/Target"), Some(Path::new("/locks")));
    assert_eq!(
        path,
        Path::new("/locks/41d1524ba40f22cf82a40da61f3ab7eaa9c38cc7c82c580b2d721d39a41da8d1.sqlite")
    );
}

#[tokio::test]
async fn write_rust_fixture() {
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_none() {
        return;
    }
    let home = Home::new();
    let paths = &home.paths;

    let mut openai = connection(ProviderName::Openai, ConnectionMode::ApiKey);
    openai.method_id = Some("api_key".to_string());
    openai.api_key = Some("openai-test-key".to_string());
    save_provider_connection(paths, openai).await.unwrap();
    save_provider_connection(
        paths,
        connection(ProviderName::Google, ConnectionMode::Oauth),
    )
    .await
    .unwrap();
    let mut bedrock = connection(ProviderName::Bedrock, ConnectionMode::Credentials);
    bedrock.values = Some(HashMap::from([
        ("region".to_string(), "us-east-1".to_string()),
        (
            "note".to_string(),
            "a \"quoted\" \\ line\nand é 🦀".to_string(),
        ),
    ]));
    let mut store = save_provider_connection(paths, bedrock).await.unwrap();
    store.tool_api_keys = Some(ToolApiKeys {
        exa: Some("exa-test-key".to_string()),
        parallel: None,
        perplexity: None,
    });
    write_connection_store(paths, &store).await.unwrap();

    for id in [" org/modèle:1 ", "a-model"] {
        upsert_custom_model(paths, ProviderName::Openai, id)
            .await
            .unwrap();
    }

    let models = [
        ModelPreferenceUpdate {
            id: "gpt-b".to_string(),
            enabled: false,
        },
        ModelPreferenceUpdate {
            id: "gpt-a".to_string(),
            enabled: true,
        },
    ];
    set_model_preferences(paths, ProviderName::Openai, &models)
        .await
        .unwrap();
    set_model_compaction(
        paths,
        ProviderName::Google,
        "flash",
        ModelCompactionMode::Auto,
    )
    .await
    .unwrap();

    let model = json!({
        "id": "ornith@q4", "displayName": "Ornith", "isDefault": true, "supportsImageInput": false,
        "reasoning": { "availableEfforts": ["low", "high"] },
        "runtimeOptions": { "contextLength": 131072, "temperature": 0.5, "apiKey": "never saved" },
    });
    let found = ModelDiscoveryResult {
        provider: ProviderName::Lmstudio,
        source: ModelDiscoverySource::LocalHttp,
        models: vec![serde_json::from_value(model).unwrap()],
        updated_at: None,
        expires_at: None,
        message: None,
    };
    write_model_discovery_cache(paths, ProviderName::Lmstudio, found, Some(LM_STUDIO), None)
        .await
        .unwrap();

    home.save_patch(ProjectConfigPatch {
        provider: Some(ProviderName::Openai),
        model: Some("gpt-5.4".to_string()),
        allowed_child_model_refs: Some(vec!["openai:gpt-5.4".to_string()]),
        memory_generation_model: Some("gpt-5.4-mini".to_string()),
        observability_enabled: Some(true),
        skill_improvement_scope: Some(SkillImprovementScope::All),
        workflow_max_concurrent_agents: Some(4),
        tool_output_overflow_chars: Some(None),
        user_name: Some("Zoë".to_string()),
        user_profile: Some(UserProfilePatch {
            work: Some("Research".to_string()),
            ..Default::default()
        }),
        tool_calling: Some(ToolCallingPatch {
            code_mode: Some(true),
            ..Default::default()
        }),
        provider_options:
            json!({ "openai": { "reasoningEffort": "high", "baseUrl": "https://never.saved" } })
                .as_object()
                .cloned(),
        ..Default::default()
    })
    .await;

    fs::create_dir_all(fixtures("rust")).unwrap();
    for (name, path) in home.files() {
        fs::copy(path, fixtures("rust").join(name)).unwrap();
    }
}
