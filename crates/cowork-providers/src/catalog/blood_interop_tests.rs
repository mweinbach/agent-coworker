//! The Blood port (`blood/model_catalog`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/model_catalog.json` holds inputs and what Rust makes of them, and
//! `blood/model_catalog/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/model_catalog/src/lib.blood` lists it.

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::*;
use crate::bedrock::{BedrockAuthConfig, BedrockAuthMethod};
use crate::blood_interop_shared::{Dice, check_fixture};

const TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn blood_model_catalog_cases_are_up_to_date() {
    let server = Server::start().await;
    check_fixture(
        "model_catalog",
        &[
            ("names", names()),
            ("lists", lists(&server).await),
            ("lmstudio", lmstudio(&server).await),
            ("bedrock", bedrock(&server).await),
            ("facts", facts()),
            ("bundled", bundled()),
            ("discovered", discovered()),
            ("choices", choices()),
        ],
    );
}

/// Answers with what `answers` has for the path, the `type` and the `nextToken`, or with 404.
struct Server {
    url: String,
    answers: Arc<Mutex<HashMap<String, Value>>>,
}

impl Server {
    async fn start() -> Self {
        let answers = Arc::new(Mutex::new(HashMap::<String, Value>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = answers.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let query: HashMap<String, String> =
                url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
                    .into_owned()
                    .collect();
            let of = |key: &str| query.get(key).cloned().unwrap_or_default();
            let key = format!("{}|{}|{}", uri.path(), of("type"), of("nextToken"));
            let answer = shared.lock().unwrap().get(&key).cloned();
            async move {
                match answer {
                    Some(answer) => (axum::http::StatusCode::OK, axum::Json(answer)),
                    None => (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({}))),
                }
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, answers }
    }

    fn set(&self, answers: impl IntoIterator<Item = (String, Value)>) {
        *self.answers.lock().unwrap() = answers.into_iter().collect();
    }
}

fn built_in_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn supported(provider: ProviderName) -> Vec<SupportedModel> {
    load_builtin_models_for(&built_in_dir(), provider)
}

/// The models of [`supported`] to make cases of. Blood knows more about how some of Google's think, see
/// `blood/google_interactions/src/lib.blood`.
fn alike(provider: ProviderName) -> Vec<SupportedModel> {
    let mut models = supported(provider);
    models.retain(|m| !m.id.contains("gemini-2.5-flash-lite") && !m.id.contains("helium"));
    models
}

fn maybe(dice: &mut Dice, entry: &mut Value, key: &str, values: &[Value]) {
    if dice.roll(3) > 0 {
        entry[key] = dice.pick(values).clone();
    }
}

const IDS: &[&str] = &[
    "gemini-3.5-flash",
    "gemini-9-neon",
    "gemini-9-neon-eap",
    "gemini-9-image",
    "gemini-9_robotics",
    "gemini-9-computer-use-x",
    "gemini-2.5-pro",
    "gemini-pro-latest",
    "gemini-omni-flash-1",
    "gemini-embedding-001",
    "Gemini-10-Flash",
    "claude-opus-4-8",
    "claude-sonnet-5",
    "Claude-3-haiku",
    "gpt-5.4",
    "gpt-6-new",
    "gpt-4o-mini",
    "o3",
    "o1-pro",
    "omni-moderation-latest",
    "o4.1-x",
    "gpt-4o-transcribe",
    "text-embedding-3-large",
    "MiniMax-M3",
    "minimax-m9-highspeed",
    "accounts/fireworks/models/kimi-k2p6",
    "accounts/fireworks/routers/kimi-k2p6-turbo",
    "accounts/fireworks/models/flux-1-dev",
    "fireworks/glm-5p2",
    "nvidia/nemotron-3-ultra-550b-a55b",
    "nvidia/nemoguard-8b",
    "moonshotai/Kimi-K2.6",
    "deepseek-ai/DeepSeek-V4-Pro",
    "zai-org/GLM-5.2",
    "glm-5.2-air",
    "glm-5.20",
    "Qwen/qwen4-vl-oss",
    "meta-llama/Llama-4-Scout",
    "meta-llama/Llama-Guard-4",
    "big-pickle",
    "élan-instruct_v2",
    "chat-bison-001",
    "text to speech chat",
    "a",
];

fn names() -> Value {
    let names = [
        "Gemini 9 Neon",
        " [Confidential] Gemini 9 ",
        "[CONFIDENTIAL]",
        "Neon [confidential]",
        "",
    ];
    let ids = IDS.iter().copied().chain([
        "models/gemini-9",
        " GPT-5 ",
        "--",
        "o1",
        "o11",
        "veo-3",
        "mcp_ai-tool",
    ]);
    ids.enumerate()
        .map(|(i, id)| {
            let name = names[i % names.len()];
            json!({
                "id": id,
                "name": name,
                "readable": humanize_model_id(id),
                "notForChat": model_deny_regex().is_match(id),
                "special": is_excluded_google_model(id) && !model_deny_regex().is_match(id),
                "early": is_google_eap_or_confidential_model(id, name, None),
                "gemini": normalize_google_display_name(name),
                "reasons": is_openai_reasoning_id(id),
                "picked": is_curated_open_model_default(id),
            })
        })
        .collect()
}

const API_PROVIDERS: &[ProviderName] = &[
    ProviderName::Google,
    ProviderName::Anthropic,
    ProviderName::Openai,
    ProviderName::Baseten,
    ProviderName::Together,
    ProviderName::Fireworks,
    ProviderName::Firepass,
    ProviderName::Nvidia,
    ProviderName::Minimax,
    ProviderName::OpencodeGo,
    ProviderName::OpencodeZen,
];

/// An entry of a list, with whatever some provider has in its own.
fn listed(dice: &mut Dice, provider: ProviderName) -> Value {
    let known = alike(provider);
    let id = match dice.roll(3) {
        0 if !known.is_empty() => dice.pick(&known).id.clone(),
        1 => match provider {
            ProviderName::Google => (*dice.pick(&IDS[..11])).to_string(),
            ProviderName::Anthropic => (*dice.pick(&IDS[11..14])).to_string(),
            _ => (*dice.pick(IDS)).to_string(),
        },
        _ => (*dice.pick(IDS)).to_string(),
    };
    let mut entry = json!({});
    if provider == ProviderName::Google {
        entry["name"] = json!(if dice.roll(4) > 0 {
            format!("models/{id}")
        } else {
            id
        });
        let methods = [
            json!(["generateContent", "countTokens"]),
            json!(["streamGenerateContent"]),
            json!(["generateContent"]),
            json!(["embedContent"]),
        ];
        entry["supportedGenerationMethods"] = dice.pick(&methods).clone();
        let shown = [json!("Gemini 9 Neon"), json!("[Confidential] Neon")];
        maybe(dice, &mut entry, "displayName", &shown);
        maybe(dice, &mut entry, "thinking", &[json!(true), json!(false)]);
        if dice.roll(4) == 0 {
            entry["thinkingLevels"] = json!(["HIGH", "low", "odd"]);
        }
        maybe(dice, &mut entry, "description", &[json!("Fast.")]);
        return entry;
    }
    let key = if provider == ProviderName::Anthropic {
        "id"
    } else {
        *dice.pick(&["id", "id", "id", "model", "name"])
    };
    entry[key] = json!(id);
    if provider == ProviderName::Anthropic {
        maybe(
            dice,
            &mut entry,
            "display_name",
            &[json!("Claude New"), json!(id)],
        );
        return entry;
    }
    if key != "name" {
        let key = *dice.pick(&["display_name", "displayName", "name"]);
        maybe(dice, &mut entry, key, &[json!("Some Name"), json!(id)]);
    }
    let kinds = [
        "chat",
        "Language",
        "text",
        "model",
        "serverless",
        "chat",
        "image",
        "audio",
    ]
    .map(|k| json!(k));
    if dice.roll(3) == 0 {
        entry["type"] = dice.pick(&kinds).clone();
    }
    maybe(dice, &mut entry, "object", &[json!("model")]);
    maybe(dice, &mut entry, "description", &[json!("Some model.")]);
    entry
}

async fn lists(server: &Server) -> Value {
    let client = build_http_client().unwrap();
    let mut dice = Dice(1);
    let mut out = Vec::new();
    for round in 0..14 {
        for &provider in API_PROVIDERS {
            let count = dice.roll(6) + 2;
            let entries: Vec<Value> = (0..count).map(|_| listed(&mut dice, provider)).collect();
            let key = if provider == ProviderName::Google {
                "models"
            } else {
                "data"
            };
            let answer = match round {
                0 if provider != ProviderName::Google => json!(entries),
                1 => json!({"models": entries}),
                2 => json!({key: []}),
                _ => json!({key: entries, "has_more": false}),
            };
            let base = if provider == ProviderName::Google {
                "/v1beta"
            } else {
                "/v1"
            };
            server.set([(format!("{base}/models||"), answer.clone())]);
            let found = discover_api_models_http(
                &client,
                &supported(provider),
                provider,
                Some("key"),
                Some(&format!("{}{base}", server.url)),
                TIMEOUT,
                None,
            )
            .await
            .unwrap();
            out.push(json!({"provider": provider, "answer": answer, "models": found.models}));
        }
    }
    json!(out)
}

async fn lmstudio(server: &Server) -> Value {
    let client = build_http_client().unwrap();
    let mut dice = Dice(2);
    let mut out = Vec::new();
    let ids = [
        "qwen/qwen3-8b",
        "google/gemma-3",
        "Llama-3.2",
        "text-embedding-nomic",
        "whisper-large",
        "phi-4",
    ];
    for _ in 0..60 {
        let plain = (dice.roll(4) > 0).then(|| {
            let mut entries = Vec::new();
            for id in ids {
                if dice.roll(3) == 0 {
                    continue;
                }
                let mut entry = json!({"id": id, "object": "model"});
                maybe(
                    &mut dice,
                    &mut entry,
                    "type",
                    &[json!("llm"), json!("embedding")],
                );
                entries.push(entry);
            }
            json!({"data": entries})
        });
        // Without the plain list there has to be this one.
        let native = (plain.is_none() || dice.roll(3) > 0).then(|| {
            let entries: Vec<Value> = ids
                .iter()
                .filter(|id| !id.contains("whisper"))
                .map(|id| {
                    let mut entry = json!({"type": "llm", "key": id});
                    maybe(&mut dice, &mut entry, "display_name", &[json!("Nice Name")]);
                    maybe(&mut dice, &mut entry, "description", &[json!("A model.")]);
                    maybe(
                        &mut dice,
                        &mut entry,
                        "loaded_instances",
                        &[json!([]), json!([{"id": "x", "config": {}}])],
                    );
                    maybe(
                        &mut dice,
                        &mut entry,
                        "capabilities",
                        &[json!({"vision": true}), json!({"vision": false}), json!({})],
                    );
                    entry
                })
                .collect();
            json!({"models": entries})
        });
        let answers = [("/v1/models||", &plain), ("/api/v1/models||", &native)];
        server.set(
            answers
                .into_iter()
                .filter_map(|(key, a)| Some((key.to_string(), a.clone()?))),
        );
        let found = discover_lmstudio_models_read_only(&client, &server.url, None, TIMEOUT)
            .await
            .unwrap();
        let mut models = json!(found.models);
        for m in models.as_array_mut().unwrap() {
            // Blood always says where they come from.
            m["runtimeOptions"] = json!({"source": "local-http"});
        }
        out.push(json!({"plain": plain, "native": native, "models": models}));
    }
    json!(out)
}

async fn bedrock(server: &Server) -> Value {
    let client = build_http_client().unwrap();
    let auth = BedrockAuthConfig {
        method_id: "aws_keys".into(),
        source: "saved".into(),
        region: "us-east-1".into(),
        has_configured_region: true,
        has_configured_profile: false,
        auth: BedrockAuthMethod::SigV4 {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "made-up".into(),
            session_token: None,
        },
    };
    let ids = [
        "anthropic.claude-opus-4-8",
        "anthropic.claude-sonnet-4-5-20250929-v1:0",
        "anthropic.claude-3-haiku-20240307-v1:0",
        "amazon.nova-pro-v1:0",
        "amazon.titan-embed-text-v2:0",
        " ",
    ];
    let model_arn =
        |region: &str, id: &str| format!("arn:aws:bedrock:{region}::foundation-model/{id}");
    let mut dice = Dice(3);
    let mut out = Vec::new();
    for _ in 0..40 {
        let models: Vec<Value> = ids
            .iter()
            .map(|id| {
                let mut entry = json!({"modelId": id});
                maybe(
                    &mut dice,
                    &mut entry,
                    "modelArn",
                    &[json!(model_arn("us-east-1", id))],
                );
                maybe(
                    &mut dice,
                    &mut entry,
                    "modelName",
                    &[
                        json!("Same Name"),
                        json!(format!("Name of {id}")),
                        json!(" "),
                    ],
                );
                maybe(
                    &mut dice,
                    &mut entry,
                    "responseStreamingSupported",
                    &[json!(true), json!(true), json!(false)],
                );
                maybe(
                    &mut dice,
                    &mut entry,
                    "inputModalities",
                    &[json!(["TEXT", "IMAGE"]), json!(["TEXT"])],
                );
                maybe(
                    &mut dice,
                    &mut entry,
                    "outputModalities",
                    &[
                        json!(["TEXT"]),
                        json!(["TEXT"]),
                        json!(["EMBEDDING"]),
                        json!([]),
                    ],
                );
                maybe(
                    &mut dice,
                    &mut entry,
                    "inferenceTypesSupported",
                    &[
                        json!(["ON_DEMAND"]),
                        json!(["INFERENCE_PROFILE"]),
                        json!([]),
                    ],
                );
                entry
            })
            .collect();
        let profile = |dice: &mut Dice, n: usize| {
            let runs: Vec<Value> = (0..dice.roll(3)).map(|_| json!({"modelArn": model_arn(dice.pick(&["us-east-1", "us-west-2"]), dice.pick(&ids))})).collect();
            let mut entry = json!({"inferenceProfileId": format!("{}{}", dice.pick(&["us.", "global."]), dice.pick(&ids)), "status": dice.pick(&["ACTIVE", "ACTIVE", "ACTIVE", "OTHER"]), "models": runs});
            maybe(
                dice,
                &mut entry,
                "inferenceProfileArn",
                &[json!(format!(
                    "arn:aws:bedrock:us-east-1:1:application-inference-profile/p{n}"
                ))],
            );
            maybe(
                dice,
                &mut entry,
                "inferenceProfileName",
                &[json!("US Claude"), json!("My profile")],
            );
            entry
        };
        let profiles = |dice: &mut Dice, next: Option<&str>| {
            let entries: Vec<Value> = (0..3).map(|n| profile(dice, n)).collect();
            json!({"inferenceProfileSummaries": entries, "nextToken": next})
        };
        let provisioned: Vec<Value> = (0..3)
            .map(|n| {
                let mut entry = json!({"provisionedModelArn": format!("arn:aws:bedrock:us-east-1:1:provisioned-model/{n}"), "status": dice.pick(&["InService", "InService", "Creating"])});
                maybe(&mut dice, &mut entry, "provisionedModelName", &[json!("Mine")]);
                maybe(&mut dice, &mut entry, "foundationModelArn", &ids.map(|id| json!(model_arn("eu-west-1", id))));
                maybe(&mut dice, &mut entry, "modelArn", &ids.map(|id| json!(model_arn("us-east-1", id))));
                entry
            })
            .collect();
        let next = (dice.roll(2) > 0).then_some("a+b/c=");
        let mut answers = vec![
            (
                "/foundation-models||".to_string(),
                json!({"modelSummaries": models}),
            ),
            (
                "/inference-profiles||".to_string(),
                profiles(&mut dice, next),
            ),
            (
                "/inference-profiles||a+b/c=".to_string(),
                profiles(&mut dice, None),
            ),
            (
                "/inference-profiles|APPLICATION|".to_string(),
                profiles(&mut dice, None),
            ),
            (
                "/model-customization/custom-model-deployments||".to_string(),
                json!({"modelDeploymentSummaries": [{"customModelDeploymentArn": "arn:d/1", "customModelDeploymentName": "D"}, {"customModelDeploymentArn": "arn:d/2"}, {"customModelDeploymentName": "no ARN"}]}),
            ),
            (
                "/provisioned-model-throughputs||".to_string(),
                json!({"provisionedModelSummaries": provisioned}),
            ),
            (
                "/imported-models||".to_string(),
                json!({"modelSummaries": [{"modelArn": "arn:i/1", "modelName": "I", "instructSupported": true}, {"modelArn": "arn:i/2"}, {"modelArn": "arn:i/3", "instructSupported": false}]}),
            ),
        ];
        // What the user may not list is only left out, but not the first one.
        if dice.roll(3) == 0 {
            answers.remove(dice.roll(6) + 1);
        }
        server.set(answers.clone());
        let found = discover_bedrock_models(&client, &auth, Some(&server.url))
            .await
            .unwrap();
        out.push(json!({"answers": answers.into_iter().collect::<Map<_, _>>(), "models": found}));
    }
    json!(out)
}

/// A home with these facts about Google's models.
fn home_with(facts: &Value) -> (tempfile::TempDir, AiCoworkerPaths) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".cowork/cache/models");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("google-reasoning.json"), facts.to_string()).unwrap();
    let paths = get_ai_coworker_paths(Some(home.path()), &HashMap::new());
    (home, paths)
}

const FAR: i64 = 4_000_000_000_000;

/// What Google may have said about a model.
fn finding(dice: &mut Dice) -> Value {
    let expires = *dice.pick(&[FAR, FAR, FAR, 1]);
    match dice.roll(4) {
        0 => json!({"status": "no_thinking", "checked_at_ms": 1, "expires_at_ms": expires}),
        1 => json!({"status": "unavailable", "checked_at_ms": 1, "expires_at_ms": expires}),
        _ => {
            json!({"status": "supported", "levels": dice.pick(&[json!(["low", "high"]), json!(["minimal", "low", "medium", "high"]), json!(["low"])]), "checked_at_ms": 1, "expires_at_ms": expires})
        }
    }
}

fn facts() -> Value {
    let ids = [
        "gemini-3.5-flash",
        "gemini-3.1-pro-preview",
        "gemini-9-neon",
        "gemini-9-flash",
        "gemini-2.5-pro",
        "gemini-pro-latest",
        "gemini-omni-flash-1",
        "gemini-3-flash-preview",
        "models/Gemini-9-Neon",
    ];
    let mut dice = Dice(4);
    (0..160)
        .map(|n| {
            let id = *dice.pick(&ids);
            // Rust keeps facts in one place for the whole program, so each case has its own address.
            let url = format!("https://g{n}.example/v1beta");
            let key = format!("{url}\n{}", id.to_lowercase().trim_start_matches("models/"));
            let mut entries = Map::new();
            let mut refused = Map::new();
            if dice.roll(2) > 0 {
                entries.insert(key.clone(), finding(&mut dice));
            }
            if dice.roll(3) == 0 {
                refused.insert(
                    key,
                    dice.pick(&[json!(["high"]), json!(["minimal", "low"])])
                        .clone(),
                );
            }
            let facts = json!({"version": 1, "entries": entries, "rejected_levels": refused});
            let mut options = Map::new();
            match dice.roll(5) {
                0 => _ = options.insert("googleApiThinkingLevels".into(), json!(["low", "medium"])),
                1 => _ = options.insert("googleApiThinkingSupported".into(), json!(false)),
                2 => _ = options.insert("googleApiThinkingSupported".into(), json!(true)),
                _ => {}
            }
            let (_home, paths) = home_with(&facts);
            let own = dice
                .pick(&[
                    url.clone(),
                    format!("{}/", url.replace("https://g", "HTTPS://G")),
                ])
                .clone();
            let hint = google_api_hint_from_runtime_options(Some(&options));
            let resolved =
                resolve_google_model_reasoning(Some(&paths), Some(&own), id, hint.as_ref());
            json!({
                "model": id,
                "url": own,
                "facts": facts,
                "options": options,
                "reasoning": resolved.reasoning,
                "source": resolved.source.as_str(),
            })
        })
        .collect()
}

fn bundled() -> Value {
    ProviderName::ALL
        .iter()
        .map(|&provider| json!({"provider": provider, "entry": static_catalog_entry(provider, &supported(provider), None, None)}))
        .collect()
}

fn cached(dice: &mut Dice, provider: ProviderName) -> CachedModelDiscoveryModel {
    let known = alike(provider);
    let id = if dice.roll(2) > 0 && !known.is_empty() {
        dice.pick(&known).id.clone()
    } else if provider == ProviderName::Google {
        (*dice.pick(&IDS[..11])).to_string()
    } else {
        (*dice.pick(IDS)).to_string()
    };
    let efforts = [
        json!({"defaultEffort": "high", "availableEfforts": ["low", "high"]}),
        json!({"defaultEffort": "max", "availableEfforts": ["none", "low"]}),
        json!({"availableEfforts": ["medium", "high"]}),
        json!({}),
    ];
    let mut m = json!({"id": id, "displayName": dice.pick(&["Same", "Zeta", "alpha", "Émile", "[Confidential] X", id.as_str()])});
    if dice.roll(4) == 0 {
        m["model"] = json!(id);
        m["id"] = json!("alias");
    }
    maybe(
        dice,
        &mut m,
        "description",
        &[json!("Said by the provider."), json!("[confidential] x")],
    );
    maybe(dice, &mut m, "knowledgeCutoff", &[json!("June 2026")]);
    maybe(
        dice,
        &mut m,
        "supportsImageInput",
        &[json!(true), json!(false)],
    );
    if dice.roll(5) == 0 {
        m["isDefault"] = json!(true);
    }
    if dice.roll(3) == 0 {
        m["reasoning"] = dice.pick(&efforts).clone();
    }
    if provider != ProviderName::Google {
        maybe(
            dice,
            &mut m,
            "runtimeOptions",
            &[json!({"source": "models-api"})],
        );
    }
    if dice.roll(6) == 0 {
        m["runtimeOverrides"] = json!({"x": 1});
    }
    serde_json::from_value(m).unwrap()
}

fn entry_of(
    dice: &mut Dice,
    provider: ProviderName,
) -> (Vec<CachedModelDiscoveryModel>, ProviderCatalogEntry) {
    let count = dice.roll(7);
    let models: Vec<CachedModelDiscoveryModel> =
        (0..count).map(|_| cached(dice, provider)).collect();
    let result = ModelDiscoveryResult {
        provider,
        source: ModelDiscoverySource::Api,
        models: models.clone(),
        updated_at: None,
        expires_at: None,
        message: None,
    };
    let entry = catalog_entry_from_discovery(
        &supported(provider),
        provider,
        &result,
        None,
        None,
        None,
        None,
    );
    (models, entry)
}

fn discovered() -> Value {
    let mut dice = Dice(5);
    let mut out = Vec::new();
    for _ in 0..12 {
        for provider in ProviderName::ALL {
            let (models, entry) = entry_of(&mut dice, provider);
            out.push(json!({"provider": provider, "models": models, "entry": entry}));
        }
    }
    json!(out)
}

fn choices() -> Value {
    let mut dice = Dice(6);
    let mut out = Vec::new();
    for _ in 0..12 {
        for provider in ProviderName::ALL {
            let (models, entry) = entry_of(&mut dice, provider);
            let ids: Vec<String> = entry
                .models
                .iter()
                .map(|m| m.id.clone())
                .chain(
                    ["my-model", "gemini-9-mine", "claude-opus-4-8", "o3-mine"].map(str::to_string),
                )
                .collect();
            let mut custom = Vec::new();
            for _ in 0..dice.roll(3) {
                let mut c = json!({"id": dice.pick(&ids), "updatedAt": "2026-01-01T00:00:00Z"});
                maybe(&mut dice, &mut c, "displayName", &[json!("My Name")]);
                custom.push(serde_json::from_value::<CustomModelEntry>(c).unwrap());
            }
            custom.dedup_by(|a, b| a.id == b.id);
            let mut wishes: Vec<ModelPreferenceEntry> = Vec::new();
            for id in &ids {
                if dice.roll(4) == 0 {
                    let mut w = json!({"id": id, "updatedAt": "2026-01-01T00:00:00Z"});
                    maybe(&mut dice, &mut w, "enabled", &[json!(true), json!(false)]);
                    maybe(
                        &mut dice,
                        &mut w,
                        "compaction",
                        &[json!("auto"), json!("disabled")],
                    );
                    wishes.push(serde_json::from_value(w).unwrap());
                }
            }
            let merged = merge_custom_models_and_preferences(
                &supported(provider),
                entry,
                Some(&custom),
                Some(&wishes),
                None,
                None,
            );
            out.push(json!({"provider": provider, "models": models, "custom": custom, "wishes": wishes, "entry": merged}));
        }
    }
    json!(out)
}
