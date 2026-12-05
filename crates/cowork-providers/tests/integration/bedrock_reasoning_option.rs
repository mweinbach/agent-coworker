//! Regression: the legacy `providerOptions.bedrock.reasoning` key must still enable Claude
//! thinking on Bedrock (adaptive for Claude 4.6+, budgeted for older Claude models).

use cowork_providers::bedrock::build_converse_request_body;
use serde_json::{Map, Value, json};

fn body_for(model_id: &str, opts: Value) -> Value {
    let opts: Map<String, Value> = opts.as_object().unwrap().clone();
    build_converse_request_body(model_id, "System", &[], &[], &opts)
}

#[test]
fn legacy_bedrock_reasoning_key_enables_adaptive_thinking() {
    let body = body_for(
        "us.anthropic.claude-sonnet-4-6",
        json!({ "bedrock": { "reasoning": "high" } }),
    );
    assert_eq!(
        body["additionalModelRequestFields"]["thinking"],
        json!({ "type": "adaptive", "display": "summarized" })
    );
    assert_eq!(
        body["additionalModelRequestFields"]["output_config"]["effort"],
        json!("high")
    );
}

#[test]
fn legacy_bedrock_reasoning_key_enables_budgeted_thinking() {
    let body = body_for(
        "us.anthropic.claude-3-7-sonnet-20250219-v1:0",
        json!({ "bedrock": { "reasoning": "medium" } }),
    );
    // TS `adjustMaxTokensForThinking` with the 8192 fallback model cap (3.7 Sonnet is not in the
    // pi-ai Bedrock catalog): maxTokens 8192, budget clamped to 8192 - 1024 for answer room.
    assert_eq!(
        body["additionalModelRequestFields"]["thinking"],
        json!({ "type": "enabled", "budget_tokens": 7168 })
    );
    assert_eq!(body["inferenceConfig"]["maxTokens"], json!(8192));
}

#[test]
fn nested_bedrock_reasoning_wins_over_top_level_alias_and_off_disables() {
    let body = body_for(
        "us.anthropic.claude-sonnet-4-6",
        json!({ "reasoningEffort": "low", "bedrock": { "reasoning": "high" } }),
    );
    assert_eq!(
        body["additionalModelRequestFields"]["output_config"]["effort"],
        json!("high")
    );

    let body = body_for(
        "us.anthropic.claude-sonnet-4-6",
        json!({ "bedrock": { "reasoning": "off" } }),
    );
    assert!(body.get("additionalModelRequestFields").is_none());
}

fn thinking(body: &Value) -> &Value {
    &body["additionalModelRequestFields"]["thinking"]
}

fn effort(body: &Value) -> &Value {
    &body["additionalModelRequestFields"]["output_config"]["effort"]
}

#[test]
fn claude_5_families_are_adaptive_by_family_and_version() {
    for model in [
        "us.anthropic.claude-haiku-5-5",
        "anthropic.claude-mythos-5",
        "anthropic.claude-mythos-5-2",
        "global.anthropic.claude-opus-5-5",
        "anthropic.claude-fable-5-1",
    ] {
        let body = body_for(model, json!({ "bedrock": { "reasoning": "high" } }));
        assert_eq!(
            thinking(&body),
            &json!({ "type": "adaptive", "display": "summarized" }),
            "{model}"
        );
        assert_eq!(effort(&body), &json!("high"), "{model}");
        assert!(thinking(&body).get("budget_tokens").is_none(), "{model}");
    }
}

#[test]
fn xhigh_passes_through_only_where_supported() {
    for model in ["anthropic.claude-opus-4-7", "us.anthropic.claude-haiku-5-5"] {
        let body = body_for(model, json!({ "bedrock": { "reasoning": "xhigh" } }));
        assert_eq!(effort(&body), &json!("xhigh"), "{model}");
    }
    // Opus / Sonnet 4.6 accept `max` but not `xhigh`.
    let body = body_for(
        "anthropic.claude-opus-4-6-v1",
        json!({ "bedrock": { "reasoning": "xhigh" } }),
    );
    assert_eq!(effort(&body), &json!("max"));
}

#[test]
fn none_disables_thinking_only_where_the_model_allows_it() {
    for model in [
        "anthropic.claude-opus-5",
        "anthropic.claude-sonnet-5",
        "anthropic.claude-haiku-5-5",
    ] {
        let body = body_for(
            model,
            json!({ "bedrock": { "reasoning": "none", "temperature": 0.2 } }),
        );
        assert_eq!(thinking(&body), &json!({ "type": "disabled" }), "{model}");
        assert!(
            body["additionalModelRequestFields"]
                .get("output_config")
                .is_none()
        );
        assert_eq!(
            body["inferenceConfig"]["temperature"],
            json!(0.2),
            "{model}"
        );
    }
    // Opus / Sonnet 5.5, Fable and Mythos reject `disabled`: they keep (visible) adaptive
    // thinking, and temperature stays suppressed.
    for model in [
        "anthropic.claude-opus-5-5",
        "anthropic.claude-sonnet-5-5",
        "anthropic.claude-fable-5-2",
        "anthropic.claude-mythos-5",
    ] {
        let body = body_for(
            model,
            json!({ "bedrock": { "reasoning": "none", "temperature": 0.2 } }),
        );
        assert_eq!(
            thinking(&body),
            &json!({ "type": "adaptive", "display": "summarized" }),
            "{model}"
        );
        assert!(body.get("inferenceConfig").is_none(), "{model}");
    }
}

#[test]
fn claude_5_without_effort_requests_summarized_adaptive_thinking() {
    let body = body_for("global.anthropic.claude-opus-5-5", json!({}));
    assert_eq!(
        thinking(&body),
        &json!({ "type": "adaptive", "display": "summarized" })
    );
    assert!(
        body["additionalModelRequestFields"]
            .get("output_config")
            .is_none()
    );
    // Claude 4.6 does not think unless asked.
    let body = body_for("us.anthropic.claude-sonnet-4-6", json!({}));
    assert!(body.get("additionalModelRequestFields").is_none());
}
