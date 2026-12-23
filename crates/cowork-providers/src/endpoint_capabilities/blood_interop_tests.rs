//! The Blood port (`blood/inference/src/endpoint_tools.blood`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/endpoint_tools.json` holds inputs and what Rust makes of them, and
//! `blood/providers/src/endpoint_check_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/inference/src/lib.blood` lists it.

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture};
use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn blood_endpoint_tools_cases_are_up_to_date() {
    check_fixture(
        "endpoint_tools",
        &[
            ("known", known()),
            ("answers", answers().await),
            ("names", names()),
        ],
    );
}

const PROVIDERS: &[ProviderName] = &[
    ProviderName::Openai,
    ProviderName::Anthropic,
    ProviderName::CodexCli,
    ProviderName::Google,
    ProviderName::Together,
];

/// Models that Rust and the documentation agree on.
const GPTS: &[&str] = &[
    "gpt-5.6",
    "GPT-5.6-mini",
    "gpt-5.10-codex",
    "gpt-6",
    "gpt-6-sol",
    "gpt-12.1",
    " openai/gpt-5.7 ",
    "gpt-5.3-codex",
    "gpt-5",
    "gpt-5-2025-08-07",
    "gpt-4o",
    "gpt-4.1-mini",
    "gpt-oss-120b",
    "o3",
    "chatgpt-5.6",
    "llama-5.6",
];
const CLAUDES: &[&str] = &[
    "claude-opus-4-5",
    "claude-opus-4-5-20251101",
    "claude-sonnet-4.6",
    "Claude-Opus-4-8",
    "claude-sonnet-5",
    "anthropic/claude-opus-5.6",
    "claude-sonnet-5-6",
    "claude-haiku-4-5",
    "claude-haiku-4-5-20251001",
    "anthropic/claude-haiku-4.5",
    "claude-3-5-haiku-20241022",
    "claude-3-7-sonnet-latest",
    "claude-3-opus-20240229",
    "opus-4-8",
    "gpt-5.6",
];

fn models_of(provider: ProviderName) -> &'static [&'static str] {
    if provider == ProviderName::Anthropic {
        CLAUDES
    } else {
        GPTS
    }
}

const OPENAI_URLS: &[&str] = &[
    "",
    "https://api.openai.com/v1",
    "https://eu.api.openai.com/v1//",
    "HTTPS://API.OPENAI.COM/v1",
];
const ANTHROPIC_URLS: &[&str] = &[
    "",
    "https://api.anthropic.com",
    "https://eu.anthropic.com/v1/",
];
/// Servers that nobody knows, some with a name that only looks right.
const OTHER_URLS: &[&str] = &[
    "https://gateway.example/v1",
    "http://127.0.0.1:8080/v1",
    "https://api.openai.com.example/v1",
    "https://notapi.openai.com/v1",
    "https://api.anthropic.com.example",
    "https://notanthropic.com",
    "https://notopenrouter.ai/api/v1",
    "https://example.com/openrouter.ai",
    "not an address",
];

fn found(caps: &EndpointToolCapabilities) -> Value {
    json!({
        "search": caps.native_tool_search,
        "code": caps.native_programmatic_tool_calling,
        "host": caps.endpoint_host,
    })
}

/// What a turn may use, before and after a server refused something.
fn known() -> Value {
    let mut dice = Dice(7);
    let mut cases = Vec::new();
    let strategies = [
        ToolCallingStrategy::Auto,
        ToolCallingStrategy::Native,
        ToolCallingStrategy::Harness,
    ];
    for n in 0..400 {
        let provider = *dice.pick(PROVIDERS);
        let own = match provider {
            ProviderName::Openai => OPENAI_URLS,
            ProviderName::Anthropic => ANTHROPIC_URLS,
            _ => &[""],
        };
        let strategy = *dice.pick(&strategies);
        // Blood lets every model search at OpenRouter, so only a strategy that doesn't look at the model is the same.
        let url = match dice.roll(4) {
            0 if strategy != ToolCallingStrategy::Auto => "https://openrouter.ai/api/v1",
            0 | 1 => dice.pick(OTHER_URLS),
            _ => dice.pick(own),
        };
        let mut model = dice.pick(models_of(provider)).to_string();
        let mut refused = Vec::new();
        for _ in 0..[0, 0, 1, 2][dice.roll(4)] {
            refused.push((dice.roll(2) == 1, dice.roll(2) == 1));
        }
        if !refused.is_empty() {
            // Rust remembers it for all tests, so no two may have the same model.
            model = format!("{}-x{n}", model.trim());
        }
        for (search, code) in &refused {
            if *search || *code {
                record_rejected_native_capability(
                    provider,
                    Some(url),
                    &model.to_uppercase(),
                    *search,
                    *code,
                    "",
                );
            }
        }
        let caps = resolve_endpoint_tool_capabilities(provider, Some(url), &model, strategy);
        let mut tools = found(&caps);
        // Rust names no host for Codex, and Blood has no usual address for it either.
        if provider == ProviderName::CodexCli {
            tools["host"] = Value::Null;
        }
        cases.push(json!({
            "provider": provider.as_str(), "url": url, "model": model, "strategy": strategy,
            "refused": refused, "tools": tools,
        }));
    }
    json!(cases)
}

/// What a server's answer about a model means. The server is always here, only its name differs.
async fn answers() -> Value {
    let mut dice = Dice(11);
    let mut cases = Vec::new();
    for _ in 0..300 {
        let provider = *dice.pick(&[ProviderName::Openai, ProviderName::Anthropic]);
        let is_anthropic = provider == ProviderName::Anthropic;
        let official = dice.roll(2) == 1;
        let url = match (official, is_anthropic) {
            (true, true) => "https://api.anthropic.com/v1",
            (true, false) => "https://api.openai.com/v1",
            _ => "https://gateway.example/v1",
        };
        let model = dice.pick(models_of(provider)).to_string();
        // The other answers of the companies' own servers are where Blood differs.
        let status = *dice.pick(if official {
            &[200, 200, 200, 201, 401, 403, 404][..]
        } else {
            &[200, 200, 200, 200, 401, 404, 429, 500][..]
        });
        let mut body = json!({"object": "model"});
        if dice.roll(2) == 1 {
            body["id"] = json!(dice.pick(models_of(provider)));
        }
        if dice.roll(2) == 1 {
            body["owned_by"] = dice
                .pick(&[json!("OpenAI"), json!("system"), json!("me"), json!(1)])
                .clone();
        }
        if dice.roll(2) == 1 {
            body["type"] = dice.pick(&[json!("model"), json!("list")]).clone();
        }
        if dice.roll(2) == 1 {
            let says = [
                json!(true),
                json!(false),
                json!({"supported": true}),
                json!({"supported": false}),
                json!({"supported": "yes"}),
                json!({}),
                json!(null),
                json!("true"),
            ];
            let mut can = Map::new();
            for name in ["tool_search", "code_execution", "programmatic_tool_calling"] {
                if dice.roll(3) > 0 {
                    can.insert(name.into(), dice.pick(&says).clone());
                }
            }
            body["capabilities"] = if dice.roll(8) == 0 {
                json!(["tool_search"])
            } else {
                Value::Object(can)
            };
        }
        let mut text = body.to_string();
        if !official && dice.roll(8) == 0 {
            text.truncate(text.len() - 1);
        }
        let header = !is_anthropic && dice.roll(4) == 0;
        let caps = probe(provider, url, &model, status, header, text.clone()).await;
        cases.push(json!({
            "provider": provider.as_str(), "url": url, "model": model, "status": status,
            "header": header, "body": text, "tools": found(&caps),
        }));
    }
    json!(cases)
}

async fn probe(
    provider: ProviderName,
    url: &str,
    model: &str,
    status: u16,
    header: bool,
    body: String,
) -> EndpointToolCapabilities {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let here = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(move || async move {
        let mut headers = HeaderMap::new();
        if header {
            headers.insert("openai-processing-ms", HeaderValue::from_static("5"));
        }
        (StatusCode::from_u16(status).unwrap(), headers, body)
    });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = build_http_client_for_url(&here).unwrap();
    let before = classify_static_endpoint_capabilities(provider, Some(url), model);
    let host = parse_endpoint_host(url);
    let caps = if provider == ProviderName::Anthropic {
        probe_anthropic_model_endpoint(
            &client,
            &here,
            host.as_deref(),
            model,
            "k",
            None,
            &before,
            1,
        )
        .await
    } else {
        probe_openai_model_endpoint(
            &client,
            &here,
            host.as_deref(),
            model,
            "k",
            None,
            &before,
            1,
        )
        .await
    };
    server.abort();
    caps
}

/// Which of our tools stay in the request, and which may be called from code.
fn names() -> Value {
    let plain = json!({"type": "object", "properties": {"ref": {"type": "string"}}});
    let referring = json!({"type": "object", "properties": {"a": {"anyOf": [{"$ref": "#"}]}}});
    let mut cases = Vec::new();
    for name in NATIVE_EAGER_CORE_TOOLS
        .iter()
        .chain(NON_PROGRAMMATIC_TOOL_NAMES)
        .chain(&["webSearch", "mcp__a__read", "Bash", "BASHES", ""])
    {
        for parameters in [&plain, &referring] {
            let tool: ToolDefinition = serde_json::from_value(
                json!({"name": name, "description": "", "parameters": parameters}),
            )
            .unwrap();
            cases.push(json!({
                "tool": tool,
                // `turn_runner.rs` adds this one.
                "stays": is_native_eager_core_tool(name) || *name == "codeMode",
                "openai": is_programmatic_eligible_tool(&tool, NativeProgrammaticToolCallingKind::OpenAiResponses),
                "anthropic": is_programmatic_eligible_tool(
                    &tool,
                    NativeProgrammaticToolCallingKind::AnthropicCodeExecution20260120,
                ),
            }));
        }
    }
    json!(cases)
}
