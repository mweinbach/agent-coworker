use std::collections::HashMap;
use std::fs;

use cowork_config::{
    CachedModelDiscoveryModel, ModelDiscoveryResult, ModelDiscoverySource, ModelPreferenceUpdate,
    ProviderName, clear_model_discovery_cache, get_ai_coworker_paths, purge_provider_config_refs,
    read_custom_model_store, read_model_discovery_cache, read_model_preferences_store,
    remove_provider_custom_models, reset_model_preferences, set_model_preferences,
    upsert_custom_model, write_model_discovery_cache,
};
use serde_json::json;

fn cached_model(id: &str) -> CachedModelDiscoveryModel {
    CachedModelDiscoveryModel {
        id: id.to_string(),
        model: None,
        display_name: id.to_string(),
        description: None,
        knowledge_cutoff: None,
        supports_image_input: None,
        is_default: None,
        reasoning: None,
        runtime_options: None,
        runtime_overrides: None,
    }
}

fn discovery_result(provider: ProviderName, model_id: &str) -> ModelDiscoveryResult {
    ModelDiscoveryResult {
        provider,
        source: ModelDiscoverySource::Api,
        models: vec![cached_model(model_id)],
        updated_at: None,
        expires_at: None,
        message: None,
    }
}

/// Disconnecting a provider must leave nothing behind that still selects its models: custom
/// model ids, enabled/disabled preferences, cached discovery results and `provider:model` refs in
/// a workspace config. Another provider's state has to survive untouched.
#[tokio::test]
async fn disconnecting_a_provider_purges_its_models_preferences_cache_and_config_refs() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = get_ai_coworker_paths(Some(tmp.path()), &HashMap::new());

    upsert_custom_model(&paths, ProviderName::OpencodeGo, "glm-5.1")
        .await
        .unwrap();
    upsert_custom_model(&paths, ProviderName::Google, "gemini-4-neon")
        .await
        .unwrap();
    for (provider, model) in [
        (ProviderName::OpencodeGo, "glm-5.1"),
        (ProviderName::Google, "gemini-4-neon"),
    ] {
        set_model_preferences(
            &paths,
            provider,
            &[ModelPreferenceUpdate {
                id: model.to_string(),
                enabled: false,
            }],
        )
        .await
        .unwrap();
    }

    for (provider, scope) in [
        (ProviderName::OpencodeGo, None),
        (ProviderName::OpencodeGo, Some("https://example.test/v1")),
        (ProviderName::Google, None),
    ] {
        write_model_discovery_cache(
            &paths,
            provider,
            discovery_result(provider, "m1"),
            scope,
            None,
        )
        .await
        .unwrap();
    }

    let project_cowork_dir = tmp.path().join("workspace").join(".cowork");
    fs::create_dir_all(&project_cowork_dir).unwrap();
    fs::write(
        project_cowork_dir.join("config.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({
                "provider": "opencode-go",
                "model": "glm-5.1",
                "preferredChildModel": "glm-5.1",
                "preferredChildModelRef": "opencode-go:glm-5.1",
                "allowedChildModelRefs": ["opencode-go:glm-5.1", "google:gemini-4-neon"],
                "memoryGenerationModel": "opencode-go:glm-5.1",
                "skillImprovementModel": "google:gemini-4-neon",
                "providerOptions": {
                    "opencode-go": { "reasoningEffort": "high" },
                    "google": { "thinkingConfig": { "thinkingLevel": "medium" } }
                },
                "enableMcp": true
            }))
            .unwrap()
        ),
    )
    .unwrap();

    assert!(
        remove_provider_custom_models(&paths, ProviderName::OpencodeGo)
            .await
            .unwrap()
    );
    reset_model_preferences(&paths, ProviderName::OpencodeGo)
        .await
        .unwrap();
    assert_eq!(
        clear_model_discovery_cache(&paths, ProviderName::OpencodeGo).unwrap(),
        2
    );
    assert!(
        purge_provider_config_refs(&project_cowork_dir, ProviderName::OpencodeGo, None, false)
            .await
            .unwrap()
    );

    let custom = read_custom_model_store(&paths).await.unwrap();
    assert!(!custom.providers.contains_key(&ProviderName::OpencodeGo));
    assert_eq!(custom.providers[&ProviderName::Google].len(), 1);

    let prefs = read_model_preferences_store(&paths).await.unwrap();
    assert!(!prefs.providers.contains_key(&ProviderName::OpencodeGo));
    assert_eq!(prefs.providers[&ProviderName::Google].len(), 1);

    assert!(
        read_model_discovery_cache(&paths, ProviderName::OpencodeGo, None)
            .await
            .is_none()
    );
    assert!(
        read_model_discovery_cache(
            &paths,
            ProviderName::OpencodeGo,
            Some("https://example.test/v1")
        )
        .await
        .is_none()
    );
    assert!(
        read_model_discovery_cache(&paths, ProviderName::Google, None)
            .await
            .is_some()
    );

    let config: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project_cowork_dir.join("config.json")).unwrap())
            .unwrap();
    assert!(config.get("provider").is_none(), "{config}");
    assert!(config.get("model").is_none(), "{config}");
    assert!(config.get("preferredChildModel").is_none(), "{config}");
    assert!(config.get("preferredChildModelRef").is_none(), "{config}");
    assert_eq!(
        config["allowedChildModelRefs"],
        json!(["google:gemini-4-neon"])
    );
    assert!(config.get("memoryGenerationModel").is_none(), "{config}");
    assert_eq!(
        config["skillImprovementModel"],
        json!("google:gemini-4-neon")
    );
    assert!(config["providerOptions"].get("opencode-go").is_none());
    assert_eq!(
        config["providerOptions"]["google"]["thinkingConfig"]["thinkingLevel"],
        json!("medium")
    );
    assert_eq!(config["enableMcp"], json!(true));

    // A second pass finds nothing left to remove.
    assert!(
        !purge_provider_config_refs(&project_cowork_dir, ProviderName::OpencodeGo, None, false)
            .await
            .unwrap()
    );
    assert!(
        !remove_provider_custom_models(&paths, ProviderName::OpencodeGo)
            .await
            .unwrap()
    );
}
