//! Unit tests for Settings navigation, gating, target resolution, and primitives.

use super::conversation_import::build_import_source_params;
use super::desktop::{
    DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR, format_quick_chat_shortcut_label,
    parse_quick_chat_accelerator, shortcut_to_accelerator,
};
use super::developer::{parse_libreoffice_status, resolve_workspace_overflow_config};
use super::experiments::{KNOWN_FEATURE_FLAGS, is_flag_enabled, resolve_flag_enabled};
use super::manage_models_dialog::{
    can_add_custom_model, can_configure_compaction, custom_model_placeholder,
    filter_provider_models,
};
use super::mcp_server_draft::{
    McpDraftInput, build_mcp_server_config, draft_from_summary, parse_args_line, parse_env_lines,
    parse_header_lines,
};
use super::primitives::{
    entity_palette_index, format_byte_size, management_targets, name_initials,
};
use super::privacy_telemetry::apply_privacy_patch;
use super::providers::{
    LmStudioPickerModelRow, fallback_providers, is_provider_connected, lmstudio_picker_model_rows,
    provider_model_preview,
};
use super::providers_utils::{
    compare_models_for_display, extract_rate_limit_hint, provider_status_badge,
    sort_and_filter_providers,
};
use super::remote_access::{parse_phone_permissions, update_phone_permission_string};
use super::shell::{page_key, resolve_active_page, settings_groups};
use super::updates::{is_allowed_release_link, updater_status_meta};
use super::usage::{aggregate_usage, format_estimated_cost, format_token_count};
use crate::actions::{Action, NativeCommand, NavAction, SettingsAction};
use crate::router::SettingsPageId;
use crate::state::{
    AppState, DesktopPlatformOverride, McpServerSummary, PrivacyTelemetrySettings,
    ProviderModelSummary, ProviderStatusSummary, ProviderSummary, ThreadRecord, ThreadRuntime,
    UpdaterState, UsageSummary, WorkspaceRecord,
};
use crate::views::base::Tone;

#[test]
fn settings_groups_gate_remote_access_and_experiments() {
    let minimal = settings_groups(false, false);
    let ids: Vec<SettingsPageId> = minimal
        .iter()
        .flat_map(|g| g.pages.iter().map(|p| p.id))
        .collect();
    assert!(!ids.contains(&SettingsPageId::RemoteAccess));
    assert!(!ids.contains(&SettingsPageId::Experiments));
    assert_eq!(ids.len(), 12);

    let full = settings_groups(true, true);
    let full_ids: Vec<SettingsPageId> = full
        .iter()
        .flat_map(|g| g.pages.iter().map(|p| p.id))
        .collect();
    assert!(full_ids.contains(&SettingsPageId::RemoteAccess));
    assert!(full_ids.contains(&SettingsPageId::Experiments));
    assert_eq!(full_ids.len(), 14);
}

#[test]
fn resolve_active_page_normalizes_legacy_and_gated_routes() {
    let mut state = AppState::default();
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Providers,
    ))));
    assert_eq!(resolve_active_page(&state), SettingsPageId::Models);

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::RemoteAccess,
    ))));
    assert_eq!(resolve_active_page(&state), SettingsPageId::Models);

    state.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
        flag_id: "remoteAccess".to_string(),
        enabled: true,
    }));
    assert_eq!(resolve_active_page(&state), SettingsPageId::RemoteAccess);
}

#[test]
fn management_targets_collapse_one_off_chats() {
    let state = AppState {
        workspaces: vec![
            WorkspaceRecord {
                id: "chat-1".to_string(),
                name: "Ad-hoc 1".to_string(),
                path: "/tmp/c1".to_string(),
                one_off_chat: true,
                archived: false,
                created_at: 1,
                last_opened_at: 1,
                ..Default::default()
            },
            WorkspaceRecord {
                id: "ws-1".to_string(),
                name: "Project Alpha".to_string(),
                path: "/tmp/alpha".to_string(),
                one_off_chat: false,
                archived: false,
                created_at: 2,
                last_opened_at: 2,
                ..Default::default()
            },
            WorkspaceRecord {
                id: "chat-2".to_string(),
                name: "Ad-hoc 2".to_string(),
                path: "/tmp/c2".to_string(),
                one_off_chat: true,
                archived: false,
                created_at: 3,
                last_opened_at: 3,
                ..Default::default()
            },
            WorkspaceRecord {
                id: "ws-arch".to_string(),
                name: "Archived".to_string(),
                path: "/tmp/arch".to_string(),
                one_off_chat: false,
                archived: true,
                created_at: 4,
                last_opened_at: 4,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let targets = management_targets(&state);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].id, "ws-1");
    assert!(!targets[0].is_chats);
    assert_eq!(targets[1].id, "chat-1");
    assert_eq!(targets[1].label, "Chats");
    assert!(targets[1].is_chats);
}

#[test]
fn entity_icon_helpers_produce_stable_initials_and_buckets() {
    assert_eq!(name_initials("OpenAI"), "O");
    assert_eq!(name_initials("openai-codex"), "OC");
    assert_eq!(name_initials("LM Studio Local"), "LS");
    assert_eq!(name_initials("---"), "?");

    let idx = entity_palette_index("anthropic");
    assert!(idx < 5);
    assert_eq!(idx, entity_palette_index("anthropic"));
}

#[test]
fn known_feature_flags_match_expected_defaults_and_keys() {
    let mut state = AppState::default();
    let remote = KNOWN_FEATURE_FLAGS
        .iter()
        .find(|f| f.id == "remoteAccess")
        .expect("remoteAccess flag must exist");
    assert!(!resolve_flag_enabled(&state, remote));

    state.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
        flag_id: "remoteAccess".to_string(),
        enabled: true,
    }));
    assert!(resolve_flag_enabled(&state, remote));

    assert_eq!(page_key(SettingsPageId::Providers), "models");
    assert_eq!(page_key(SettingsPageId::Developer), "diagnostics");
    assert!(is_flag_enabled(&state, "menuBar"));
    assert!(is_flag_enabled(&state, "remoteAccess"));
}

#[test]
fn desktop_shortcut_formatter_handles_modifiers_and_defaults() {
    let formatted = format_quick_chat_shortcut_label(DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR);
    if cfg!(target_os = "macos") {
        assert_eq!(formatted, "⌘ ⇧ Space");
    } else {
        assert_eq!(formatted, "Ctrl+Shift+Space");
    }
    assert_eq!(format_quick_chat_shortcut_label(""), "Unset");
}

#[test]
fn usage_formatting_and_aggregation_sum_threads_and_fallback_summary() {
    assert_eq!(format_token_count(850), "850");
    assert_eq!(format_token_count(1_500), "1.50K");
    assert_eq!(format_token_count(24_500), "24.5K");
    assert_eq!(format_token_count(2_500_000), "2.5M");
    assert_eq!(format_estimated_cost(None), "—");
    assert_eq!(format_estimated_cost(Some(0.0042)), "$0.0042");
    assert_eq!(format_estimated_cost(Some(1.5)), "$1.50");

    let mut state = AppState {
        usage_summary: Some(UsageSummary {
            input_tokens: 1_000,
            output_tokens: 500,
            cached_tokens: 200,
            estimated_cost_usd: Some(0.12),
            ..Default::default()
        }),
        ..Default::default()
    };
    let fallback = aggregate_usage(&state);
    assert!(fallback.has_usage);
    assert_eq!(fallback.total_tokens(), 1_500);
    assert_eq!(fallback.total_sessions, 1);

    state.threads.push(ThreadRecord {
        id: "t1".to_string(),
        workspace_id: "ws1".to_string(),
        title: "Build UI".to_string(),
        provider: Some("anthropic".to_string()),
        model: Some("claude-sonnet-4-5".to_string()),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "t2".to_string(),
        workspace_id: "ws1".to_string(),
        title: "Write tests".to_string(),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        ..Default::default()
    });
    state.thread_runtime_by_id.insert(
        "t1".to_string(),
        ThreadRuntime {
            usage: Some(UsageSummary {
                input_tokens: 2_000,
                output_tokens: 1_000,
                cached_tokens: 300,
                estimated_cost_usd: Some(0.25),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    state.thread_runtime_by_id.insert(
        "t2".to_string(),
        ThreadRuntime {
            usage: Some(UsageSummary {
                input_tokens: 4_000,
                output_tokens: 2_000,
                cached_tokens: 0,
                estimated_cost_usd: Some(0.50),
                ..Default::default()
            }),
            ..Default::default()
        },
    );

    let agg = aggregate_usage(&state);
    assert_eq!(agg.total_sessions, 2);
    assert_eq!(agg.total_tokens(), 9_000);
    assert_eq!(agg.providers.len(), 2);
    assert_eq!(agg.providers[0].provider, "openai");
    assert_eq!(agg.providers[1].provider, "anthropic");
    assert_eq!(agg.total_models(), 2);
}

fn usage_with_cost(input: u64, cost: Option<f64>) -> UsageSummary {
    UsageSummary {
        input_tokens: input,
        output_tokens: input / 2,
        estimated_cost_usd: cost,
        ..Default::default()
    }
}

#[test]
fn aggregate_usage_skips_child_sessions_already_charged_to_the_parent() {
    let mut state = AppState::default();
    state.threads.push(ThreadRecord {
        id: "th-parent".to_string(),
        workspace_id: "ws1".to_string(),
        provider: Some("openai".to_string()),
        ..Default::default()
    });
    // The parent's usage already includes the workflow child's spend.
    state.thread_runtime_by_id.insert(
        "th-parent".to_string(),
        ThreadRuntime {
            usage: Some(usage_with_cost(3_000, Some(0.30))),
            ..Default::default()
        },
    );
    let before = aggregate_usage(&state);

    // Opening the child's transcript hydrates it into the runtime map.
    state.thread_runtime_by_id.insert(
        "agent-child".to_string(),
        ThreadRuntime {
            child_session: true,
            usage: Some(usage_with_cost(1_000, Some(0.10))),
            ..Default::default()
        },
    );
    let after = aggregate_usage(&state);
    assert_eq!(
        after, before,
        "inspecting a child transcript must not add spend"
    );
    assert_eq!(after.total_cost_usd, Some(0.30));
    assert_eq!(after.total_sessions, 1);
    let rows = super::usage::aggregate_model_usage(&state, &after);
    assert_eq!(rows.iter().map(|r| r.input_tokens).sum::<u64>(), 3_000);

    // A root session (no child flag) is still counted.
    state.thread_runtime_by_id.insert(
        "th-other".to_string(),
        ThreadRuntime {
            usage: Some(usage_with_cost(1_000, Some(0.10))),
            ..Default::default()
        },
    );
    let with_root = aggregate_usage(&state);
    assert_eq!(with_root.total_sessions, 2);
    assert!((with_root.total_cost_usd.unwrap() - 0.40).abs() < 1e-9);
}

#[test]
fn aggregate_usage_keeps_unpriced_costs_unavailable_instead_of_zero() {
    let mut state = AppState::default();
    state.thread_runtime_by_id.insert(
        "th-custom".to_string(),
        ThreadRuntime {
            usage: Some(usage_with_cost(2_000, None)),
            ..Default::default()
        },
    );
    let agg = aggregate_usage(&state);
    assert!(agg.has_usage);
    assert_eq!(agg.total_cost_usd, None);
    assert_eq!(format_estimated_cost(agg.total_cost_usd), "—");
    assert_eq!(agg.providers[0].estimated_cost_usd, None);

    // Mixed with a priced session the total is still unknown, never the priced part alone.
    state.thread_runtime_by_id.insert(
        "th-priced".to_string(),
        ThreadRuntime {
            usage: Some(usage_with_cost(1_000, Some(0.20))),
            ..Default::default()
        },
    );
    assert_eq!(aggregate_usage(&state).total_cost_usd, None);

    // All-priced sessions sum normally, and a genuine zero estimate still reads `$0.00`.
    state.thread_runtime_by_id.remove("th-custom");
    state.thread_runtime_by_id.insert(
        "th-free".to_string(),
        ThreadRuntime {
            usage: Some(usage_with_cost(500, Some(0.0))),
            ..Default::default()
        },
    );
    let priced = aggregate_usage(&state);
    assert!((priced.total_cost_usd.unwrap() - 0.20).abs() < 1e-9);
    assert_eq!(format_estimated_cost(Some(0.0)), "$0.00");
}

#[test]
fn aggregate_usage_attributes_providers_from_by_model_after_provider_switch() {
    use crate::state::ModelUsageBreakdown;

    let mut state = AppState::default();
    // Conversation ran on OpenAI, then switched its active selection to Anthropic before
    // running any Anthropic turn. Recorded `by_model` entries must keep the spending on OpenAI.
    state.threads.push(ThreadRecord {
        id: "t-switch".to_string(),
        workspace_id: "ws1".to_string(),
        title: "Switched chat".to_string(),
        provider: Some("anthropic".to_string()),
        model: Some("claude-sonnet-4-6".to_string()),
        ..Default::default()
    });
    let mut by_model = std::collections::HashMap::new();
    by_model.insert(
        "openai:gpt-5.4".to_string(),
        ModelUsageBreakdown {
            provider: "openai".to_string(),
            model: "gpt-5.4".to_string(),
            turns: 2,
            input_tokens: 3_000,
            output_tokens: 1_000,
            cached_tokens: 500,
            estimated_cost_usd: Some(0.40),
        },
    );
    by_model.insert(
        "openai:gpt-5-mini".to_string(),
        ModelUsageBreakdown {
            provider: "openai".to_string(),
            model: "gpt-5-mini".to_string(),
            turns: 1,
            input_tokens: 1_000,
            output_tokens: 200,
            cached_tokens: 0,
            estimated_cost_usd: Some(0.05),
        },
    );
    state.thread_runtime_by_id.insert(
        "t-switch".to_string(),
        ThreadRuntime {
            usage: Some(UsageSummary {
                input_tokens: 4_000,
                output_tokens: 1_200,
                cached_tokens: 500,
                estimated_cost_usd: Some(0.45),
                by_model: by_model.clone(),
            }),
            ..Default::default()
        },
    );

    let agg = aggregate_usage(&state);
    assert_eq!(agg.total_sessions, 1);
    assert_eq!(agg.providers.len(), 1);
    assert_eq!(agg.providers[0].provider, "openai");
    assert_eq!(agg.providers[0].sessions, 1);
    assert_eq!(agg.providers[0].input_tokens, 4_000);
    assert_eq!(agg.providers[0].output_tokens, 1_200);
    assert_eq!(agg.providers[0].cached_tokens, 500);
    assert!((agg.providers[0].estimated_cost_usd.unwrap() - 0.45).abs() < 1e-9);
    assert_eq!(
        agg.providers[0].models,
        vec!["gpt-5-mini".to_string(), "gpt-5.4".to_string()]
    );

    // After running an Anthropic turn in the same thread, both providers keep their exact shares.
    by_model.insert(
        "anthropic:claude-sonnet-4-6".to_string(),
        ModelUsageBreakdown {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-4-6".to_string(),
            turns: 1,
            input_tokens: 2_000,
            output_tokens: 800,
            cached_tokens: 100,
            estimated_cost_usd: Some(0.20),
        },
    );
    state
        .thread_runtime_by_id
        .get_mut("t-switch")
        .unwrap()
        .usage = Some(UsageSummary {
        input_tokens: 6_000,
        output_tokens: 2_000,
        cached_tokens: 600,
        estimated_cost_usd: Some(0.65),
        by_model,
    });

    let agg2 = aggregate_usage(&state);
    assert_eq!(agg2.total_sessions, 1);
    assert_eq!(agg2.providers.len(), 2);
    assert_eq!(agg2.providers[0].provider, "openai");
    assert_eq!(agg2.providers[0].sessions, 1);
    assert_eq!(agg2.providers[0].total_tokens(), 5_200);
    assert_eq!(agg2.providers[1].provider, "anthropic");
    assert_eq!(agg2.providers[1].sessions, 1);
    assert_eq!(agg2.providers[1].total_tokens(), 2_800);
    assert_eq!(
        agg2.providers[1].models,
        vec!["claude-sonnet-4-6".to_string()]
    );

    // Multi-session model breakdown must combine all tracked runtimes even when
    // `usage_summary` only holds the most recent single session snapshot.
    let mut second_by_model = std::collections::HashMap::new();
    second_by_model.insert(
        "google:gemini-3.1-pro".to_string(),
        ModelUsageBreakdown {
            provider: "google".to_string(),
            model: "gemini-3.1-pro".to_string(),
            turns: 3,
            input_tokens: 1_500,
            output_tokens: 500,
            cached_tokens: 0,
            estimated_cost_usd: Some(0.15),
        },
    );
    let second_usage = UsageSummary {
        input_tokens: 1_500,
        output_tokens: 500,
        cached_tokens: 0,
        estimated_cost_usd: Some(0.15),
        by_model: second_by_model,
    };
    state.threads.push(ThreadRecord {
        id: "t-second".to_string(),
        workspace_id: "ws1".to_string(),
        title: "Second chat".to_string(),
        provider: Some("google".to_string()),
        model: Some("gemini-3.1-pro".to_string()),
        ..Default::default()
    });
    state.thread_runtime_by_id.insert(
        "t-second".to_string(),
        ThreadRuntime {
            usage: Some(second_usage.clone()),
            ..Default::default()
        },
    );
    state.usage_summary = Some(second_usage);

    let agg_all = aggregate_usage(&state);
    let model_rows = super::usage::aggregate_model_usage(&state, &agg_all);
    assert_eq!(model_rows.len(), 4);
    assert!(
        model_rows
            .iter()
            .any(|r| r.provider == "openai" && r.model == "gpt-5.4" && r.turns == 2)
    );
    assert!(
        model_rows
            .iter()
            .any(|r| r.provider == "anthropic" && r.model == "claude-sonnet-4-6" && r.turns == 1)
    );
    assert!(
        model_rows
            .iter()
            .any(|r| r.provider == "google" && r.model == "gemini-3.1-pro" && r.turns == 3)
    );
}

#[test]
fn packaged_builds_use_resolved_optional_features_and_keep_experiments_hidden() {
    let mut state = AppState {
        is_packaged: true,
        ..Default::default()
    };
    assert!(!is_flag_enabled(&state, "remoteAccess"));
    state.feature_flags.insert("remoteAccess".to_string(), true);
    state
        .feature_flags
        .insert("workspacePicker".to_string(), false);

    assert!(is_flag_enabled(&state, "remoteAccess"));
    assert!(is_flag_enabled(&state, "workspacePicker"));

    let remote = KNOWN_FEATURE_FLAGS
        .iter()
        .find(|flag| flag.id == "remoteAccess")
        .expect("remoteAccess metadata");
    assert!(resolve_flag_enabled(&state, remote));

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::RemoteAccess,
    ))));
    assert_eq!(resolve_active_page(&state), SettingsPageId::RemoteAccess);
    state
        .feature_flags
        .insert("remoteAccess".to_string(), false);
    state.remote_access.running = true;
    assert_eq!(resolve_active_page(&state), SettingsPageId::RemoteAccess);
    state.remote_access.running = false;
    assert_eq!(resolve_active_page(&state), SettingsPageId::Models);
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Experiments,
    ))));
    assert_eq!(resolve_active_page(&state), SettingsPageId::Models);
}

#[test]
fn release_link_policy_restricts_to_safe_schemes() {
    assert!(is_allowed_release_link("https://example.com/releases/v1.0"));
    assert!(is_allowed_release_link("http://example.com/changelog"));
    assert!(is_allowed_release_link("mailto:support@example.com"));

    assert!(!is_allowed_release_link("javascript:alert(1)"));
    assert!(!is_allowed_release_link("file:///etc/passwd"));
    assert!(!is_allowed_release_link(
        "data:text/html,<script>alert(1)</script>"
    ));
    assert!(!is_allowed_release_link("not a url"));
}

#[test]
fn privacy_patch_clears_payloads_when_trace_telemetry_disables() {
    let active = PrivacyTelemetrySettings {
        crash_reports_enabled: true,
        product_analytics_enabled: false,
        ai_trace_telemetry_enabled: true,
        ai_trace_payloads_enabled: true,
        diagnostics_upload_enabled: false,
        cloud_sync_enabled: false,
    };
    let cleared = apply_privacy_patch(&active, |next| {
        next.ai_trace_telemetry_enabled = false;
    });
    assert!(!cleared.ai_trace_telemetry_enabled);
    assert!(!cleared.ai_trace_payloads_enabled);
}

#[test]
fn shortcut_roundtrip_and_byte_formatting() {
    let default_parsed = parse_quick_chat_accelerator(DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR)
        .expect("default shortcut parses");
    assert_eq!(
        shortcut_to_accelerator(&default_parsed),
        DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR
    );
    assert!(parse_quick_chat_accelerator("Option+Space").is_some());
    assert!(parse_quick_chat_accelerator("").is_none());

    assert_eq!(format_byte_size(512), "512 B");
    assert_eq!(format_byte_size(2048), "2.0 KB");
    assert_eq!(format_byte_size(3 * 1024 * 1024), "3.0 MB");
}

#[test]
fn mcp_draft_parsing_validation_and_roundtrip() {
    let args = parse_args_line(r#"-y "@modelcontextprotocol/server-fs" '/tmp/my dir' --flag=1"#)
        .expect("quoted args parse cleanly");
    assert_eq!(
        args,
        vec![
            "-y",
            "@modelcontextprotocol/server-fs",
            "/tmp/my dir",
            "--flag=1"
        ]
    );

    let unclosed = parse_args_line("--path \"unterminated").expect_err("unclosed quote rejected");
    assert_eq!(unclosed.field, "args");

    let env = parse_env_lines("# comment\nAPI_KEY = abc123\nEMPTY=\n").expect("env lines valid");
    assert_eq!(env.get("API_KEY").map(String::as_str), Some("abc123"));
    assert_eq!(env.get("EMPTY").map(String::as_str), Some(""));

    assert!(parse_env_lines("INVALID_LINE").is_err());

    let headers = parse_header_lines("Authorization: Bearer tok\nX-Custom: val:1")
        .expect("header lines valid");
    assert_eq!(
        headers.get("Authorization").map(String::as_str),
        Some("Bearer tok")
    );
    assert_eq!(headers.get("X-Custom").map(String::as_str), Some("val:1"));
    assert!(parse_header_lines("Bad Header: foo").is_err());

    let stdio_draft = McpDraftInput {
        name: "fs_local".to_string(),
        transport: "stdio".to_string(),
        enabled: true,
        command: "npx".to_string(),
        args: r#"-y "@scope/pkg" "/tmp/with space""#.to_string(),
        url: String::new(),
        env_lines: "TOKEN=secret".to_string(),
        header_lines: String::new(),
    };
    let (name, config) = build_mcp_server_config(&stdio_draft).expect("stdio config validates");
    assert_eq!(name, "fs_local");
    assert_eq!(config["transport"]["type"], "stdio");
    assert_eq!(config["transport"]["command"], "npx");
    assert_eq!(config["transport"]["args"][2], "/tmp/with space");
    assert_eq!(config["transport"]["env"]["TOKEN"], "secret");

    let summary = McpServerSummary {
        name: name.clone(),
        enabled: true,
        transport: "stdio".to_string(),
        config,
        ..Default::default()
    };
    let roundtrip = draft_from_summary(&summary);
    assert_eq!(roundtrip.command, "npx");
    assert_eq!(roundtrip.env_lines, "TOKEN=secret");
    assert_eq!(
        parse_args_line(&roundtrip.args).expect("roundtripped args re-parse"),
        vec!["-y", "@scope/pkg", "/tmp/with space"]
    );

    let bad_http = McpDraftInput {
        name: "remote".to_string(),
        transport: "http".to_string(),
        url: "ftp://example.com/mcp".to_string(),
        ..Default::default()
    };
    let err = build_mcp_server_config(&bad_http).expect_err("non-http scheme rejected");
    assert_eq!(err.field, "url");

    let good_http = McpDraftInput {
        name: "remote_api".to_string(),
        transport: "http".to_string(),
        enabled: false,
        url: "https://mcp.example.com/sse".to_string(),
        header_lines: "Authorization: Bearer tok".to_string(),
        ..Default::default()
    };
    let (_, http_cfg) = build_mcp_server_config(&good_http).expect("https config validates");
    assert_eq!(http_cfg["transport"]["type"], "http");
    assert_eq!(http_cfg["transport"]["url"], "https://mcp.example.com/sse");
    assert_eq!(
        http_cfg["transport"]["headers"]["Authorization"],
        "Bearer tok"
    );
    assert_eq!(http_cfg["enabled"], false);
}

#[test]
fn providers_utils_sorting_filtering_and_status_badges() {
    let custom = ProviderSummary {
        id: "custom-llm".to_string(),
        name: "Custom Proxy".to_string(),
        configured: true,
        models: vec![ProviderModelSummary {
            id: "my-fast-model".to_string(),
            name: "Fast Model".to_string(),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let openai = ProviderSummary {
        id: "openai".to_string(),
        name: "OpenAI".to_string(),
        configured: false,
        ..Default::default()
    };
    let anthropic = ProviderSummary {
        id: "anthropic".to_string(),
        name: "Anthropic".to_string(),
        configured: true,
        ..Default::default()
    };
    let list = vec![custom.clone(), openai.clone(), anthropic.clone()];
    let statuses = vec![ProviderStatusSummary {
        provider: "openai".to_string(),
        healthy: true,
        connected: true,
        ..Default::default()
    }];

    // Connected ranks first (openai), then configured built-in before custom (anthropic before custom-llm).
    let sorted = sort_and_filter_providers(&list, &statuses, "");
    let ids: Vec<&str> = sorted.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["openai", "anthropic", "custom-llm"]);

    // Query filters by nested model id/name too.
    let filtered = sort_and_filter_providers(&list, &statuses, "fast-model");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "custom-llm");

    assert_eq!(
        provider_status_badge(&openai, statuses.first()),
        ("Connected", Tone::Success)
    );
    let warn_status = ProviderStatusSummary {
        provider: "anthropic".to_string(),
        healthy: false,
        connected: false,
        detail: Some("API key expired".to_string()),
        ..Default::default()
    };
    assert_eq!(
        provider_status_badge(&anthropic, Some(&warn_status)),
        ("Needs attention", Tone::Warning)
    );
    assert_eq!(
        provider_status_badge(&openai, None),
        ("Not connected", Tone::Neutral)
    );

    let hint = extract_rate_limit_hint(Some(&serde_json::json!({
        "remainingRequests": 18,
        "limitRequests": 60
    })));
    assert_eq!(hint.as_deref(), Some("18 / 60 requests remaining"));
}

#[test]
fn remote_access_permissions_parse_and_update_json_and_csv() {
    let parsed_json =
        parse_phone_permissions(r#"{"conversations":true,"turns":false,"backups":true}"#);
    assert!(parsed_json.contains("conversations"));
    assert!(parsed_json.contains("backups"));
    assert!(!parsed_json.contains("turns"));

    let updated_json =
        update_phone_permission_string(r#"{"conversations":true,"turns":false}"#, "turns", true);
    let reparsed = parse_phone_permissions(&updated_json);
    assert!(reparsed.contains("conversations"));
    assert!(reparsed.contains("turns"));

    let parsed_csv = parse_phone_permissions("conversations, serverRequests; backups");
    assert!(parsed_csv.contains("conversations"));
    assert!(parsed_csv.contains("serverRequests"));
    assert!(parsed_csv.contains("backups"));
    let updated_csv = update_phone_permission_string("conversations,turns", "turns", false);
    assert_eq!(updated_csv, "conversations");

    // Removing the last grant renders as `"none"` (the display string, not a server patch).
    assert_eq!(
        update_phone_permission_string("conversations", "conversations", false),
        "none"
    );
    assert!(parse_phone_permissions("none").is_empty());
    assert!(parse_phone_permissions("read-only").is_empty());
    assert_eq!(parse_phone_permissions("all").len(), 7);
    assert_eq!(
        update_phone_permission_string("none", "turns", true),
        "turns"
    );

    let from_empty = update_phone_permission_string("", "backups", true);
    let reparsed_empty = parse_phone_permissions(&from_empty);
    assert!(reparsed_empty.contains("backups"));
    assert!(!reparsed_empty.contains("turns"));
}

#[test]
fn trusted_phone_toggles_never_resend_permissions_they_did_not_touch() {
    use crate::state::{RemoteAccessState, TrustedPhoneSummary};

    let phone = |permissions: &str| TrustedPhoneSummary {
        id: "phone-1".into(),
        name: "Phone".into(),
        permissions: permissions.into(),
        ..TrustedPhoneSummary::default()
    };
    let mut state = AppState {
        remote_access: RemoteAccessState {
            available: true,
            running: true,
            trusted_phones: vec![phone("turns, providerAuth, mcpAuth, conversations")],
            ..RemoteAccessState::default()
        },
        ..AppState::default()
    };
    let toggle = |state: &mut AppState, key: &str| {
        state.dispatch(Action::Settings(
            SettingsAction::SetTrustedPhonePermission {
                phone_id: "phone-1".into(),
                key: key.into(),
                enabled: false,
            },
        ));
    };

    // Revoke Turns, then Provider auth, before either request is acknowledged.
    toggle(&mut state, "turns");
    toggle(&mut state, "providerAuth");
    assert_eq!(
        parse_phone_permissions(&state.remote_access.trusted_phones[0].permissions),
        ["mcpAuth", "conversations"]
            .into_iter()
            .map(String::from)
            .collect()
    );

    // The first acknowledgement reflects only the Turns revocation, so Provider auth
    // briefly reads as granted again.
    state.apply_store_event(crate::actions::StoreEvent::RemoteAccessChanged(
        RemoteAccessState {
            available: true,
            running: true,
            trusted_phones: vec![phone("providerAuth, mcpAuth, conversations")],
            ..RemoteAccessState::default()
        },
    ));
    // Revoking MCP auth now must not carry that stale Provider auth grant.
    toggle(&mut state, "mcpAuth");

    let sent: Vec<(String, String, bool)> = state
        .services
        .emitted_native_commands
        .iter()
        .filter_map(|cmd| match cmd {
            NativeCommand::SetTrustedPhonePermission {
                phone_id,
                key,
                enabled,
            } => Some((phone_id.clone(), key.clone(), *enabled)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        vec![
            ("phone-1".to_string(), "turns".to_string(), false),
            ("phone-1".to_string(), "providerAuth".to_string(), false),
            ("phone-1".to_string(), "mcpAuth".to_string(), false),
        ]
    );
}

#[test]
fn providers_and_manage_models_helpers_filter_and_detect_connection() {
    let defaults = fallback_providers();
    assert!(defaults.iter().any(|p| p.id == "anthropic"));
    assert!(defaults.iter().any(|p| p.id == "lmstudio"));

    let lm = ProviderSummary {
        id: "lmstudio".to_string(),
        name: "LM Studio".to_string(),
        configured: true,
        ..Default::default()
    };
    let healthy = ProviderStatusSummary {
        provider: "lmstudio".to_string(),
        healthy: true,
        connected: true,
        ..Default::default()
    };
    let ws_disabled = WorkspaceRecord {
        id: "ws-1".to_string(),
        defaults: serde_json::json!({ "lmStudioEnabled": false }),
        ..Default::default()
    };
    let ws_enabled = WorkspaceRecord {
        id: "ws-1".to_string(),
        defaults: serde_json::json!({ "lmStudioEnabled": true }),
        ..Default::default()
    };
    assert!(!is_provider_connected(
        &lm,
        Some(&healthy),
        Some(&ws_disabled)
    ));
    assert!(is_provider_connected(
        &lm,
        Some(&healthy),
        Some(&ws_enabled)
    ));

    let mut models = Vec::new();
    for i in 0..10 {
        models.push(ProviderModelSummary {
            id: format!("model-{i}"),
            name: if i == 2 {
                "Claude Sonnet".to_string()
            } else {
                String::new()
            },
            enabled: i != 0,
            ..Default::default()
        });
    }
    let filtered = filter_provider_models(&models, "sonnet");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "model-2");

    let (preview, overflow) = provider_model_preview(&models);
    assert_eq!(preview.len(), 8);
    assert_eq!(overflow, 1);

    assert!(can_add_custom_model("together"));
    assert!(can_add_custom_model("anthropic"));
    assert!(!can_add_custom_model("codex-cli"));
    assert!(!can_add_custom_model("lmstudio"));
    assert!(!can_add_custom_model("openrouter"));
}

#[test]
fn lmstudio_picker_rows_list_chat_models_then_hidden_ids_lm_studio_no_longer_reports() {
    let model = |id: &str, name: &str| ProviderModelSummary {
        id: id.to_string(),
        name: name.to_string(),
        enabled: true,
        ..Default::default()
    };
    let lm = ProviderSummary {
        id: "lmstudio".to_string(),
        name: "LM Studio".to_string(),
        configured: true,
        models: vec![
            model("qwen2.5-coder", "Qwen 2.5 Coder"),
            model("nomic-embed-text-v1.5", "Nomic Embed"),
            model("llama-3.2-vision", ""),
        ],
        ..Default::default()
    };
    let row = |id: &str, label: &str, visible: bool, reported: bool| LmStudioPickerModelRow {
        id: id.to_string(),
        label: label.to_string(),
        visible,
        reported,
    };

    assert_eq!(
        lmstudio_picker_model_rows(&lm, &[]),
        vec![
            row("qwen2.5-coder", "Qwen 2.5 Coder", true, true),
            row("llama-3.2-vision", "llama-3.2-vision", true, true),
        ]
    );

    let hidden = vec!["llama-3.2-vision".to_string(), "old-model.gguf".to_string()];
    assert_eq!(
        lmstudio_picker_model_rows(&lm, &hidden),
        vec![
            row("qwen2.5-coder", "Qwen 2.5 Coder", true, true),
            row("llama-3.2-vision", "llama-3.2-vision", false, true),
            row("old-model.gguf", "old-model.gguf", false, false),
        ]
    );

    let no_models = ProviderSummary {
        models: Vec::new(),
        ..lm
    };
    assert!(lmstudio_picker_model_rows(&no_models, &[]).is_empty());
}

#[test]
fn chats_import_source_params_match_server_schema() {
    let mut state = AppState::default();
    state.settings_ui.import_selected_sources.clear();
    state
        .settings_ui
        .import_selected_sources
        .insert("codex".to_string());
    state
        .settings_ui
        .import_selected_sources
        .insert("chatgpt".to_string());

    let default_params = build_import_source_params(&state);
    assert_eq!(default_params["includeCodex"], serde_json::json!(true));
    assert_eq!(
        default_params["includeClaudeCode"],
        serde_json::json!(false)
    );
    assert_eq!(default_params["includeCowork"], serde_json::json!(false));
    assert!(default_params.get("coworkPath").is_none());
    assert!(default_params.get("sources").is_none());

    state
        .settings_ui
        .import_selected_sources
        .insert("cowork".to_string());
    state.settings_ui.import_path_edit = rune::TextEdit::new("/tmp/alt-cowork");
    let path_params = build_import_source_params(&state);
    let sources = path_params["sources"]
        .as_array()
        .expect("sources array emitted when alternate cowork path provided");
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0], serde_json::json!({ "source": "codex" }));
    assert_eq!(
        sources[1],
        serde_json::json!({ "source": "cowork", "path": "/tmp/alt-cowork" })
    );
    assert!(path_params.get("coworkPath").is_none());
}

#[test]
fn developer_libreoffice_and_overflow_config_parse_runtime_shapes() {
    let nested = serde_json::json!({
        "status": {
            "status": "available",
            "version": "24.8.3",
            "resolvedPath": "/Applications/LibreOffice.app/Contents/MacOS/soffice",
            "message": "Ready"
        }
    });
    let (avail, detail) = parse_libreoffice_status(&nested);
    assert_eq!(avail, Some(true));
    let detail_str = detail.expect("formatted LibreOffice detail");
    assert!(detail_str.contains("24.8.3"));
    assert!(detail_str.contains("soffice"));

    let missing = serde_json::json!({ "status": "missing", "message": "soffice not found" });
    assert_eq!(
        parse_libreoffice_status(&missing),
        (Some(false), Some("soffice not found".to_string()))
    );

    let ws_explicit = WorkspaceRecord {
        id: "ws-1".to_string(),
        defaults: serde_json::json!({ "defaultToolOutputOverflowChars": 12000 }),
        ..Default::default()
    };
    let rt_inherited = crate::state::WorkspaceRuntime {
        control_session_config: Some(serde_json::json!({ "toolOutputOverflowChars": 48000 })),
        ..Default::default()
    };
    assert_eq!(
        resolve_workspace_overflow_config(Some(&ws_explicit), Some(&rt_inherited)),
        (true, false, false, 12000)
    );
    assert_eq!(
        resolve_workspace_overflow_config(None, Some(&rt_inherited)),
        (true, true, false, 48000)
    );

    let ws_disabled = WorkspaceRecord {
        id: "ws-2".to_string(),
        defaults: serde_json::json!({ "defaultToolOutputOverflowChars": null }),
        ..Default::default()
    };
    assert_eq!(
        resolve_workspace_overflow_config(Some(&ws_disabled), Some(&rt_inherited)),
        (false, false, false, 48000)
    );
}

#[test]
fn slice5_workspace_subagent_and_memory_helpers_match_server_contracts() {
    use crate::views::settings::memory::{
        HOT_MEMORY_ID, build_advanced_memory_payload, resolve_draft_memory_id, resolve_user_profile,
    };
    use crate::views::settings::subagents::{
        clamp_workflow_concurrency, model_supports_reasoning, profile_id_from_name,
    };
    use crate::views::settings::workspaces::resolve_workspace_tool_calling;

    let ws = WorkspaceRecord {
        id: "ws-1".to_string(),
        user_name: Some("Maya".to_string()),
        user_profile: Some(serde_json::json!({
            "work": "Staff Engineer",
            "instructions": "Be concise",
            "details": "Prefers Rust"
        })),
        defaults: serde_json::json!({
            "defaultToolCalling": {
                "deferredToolSearch": true,
                "codeMode": false,
                "strategy": "native"
            }
        }),
        ..Default::default()
    };
    let tc = resolve_workspace_tool_calling(&ws, None);
    assert!(tc.deferred_tool_search);
    assert!(!tc.code_mode);
    assert_eq!(tc.strategy, "native");

    let default_ws = WorkspaceRecord::default();
    let default_tc = resolve_workspace_tool_calling(&default_ws, None);
    assert!(default_tc.deferred_tool_search);
    assert!(default_tc.code_mode);
    assert_eq!(default_tc.strategy, "auto");

    let partial_ws = WorkspaceRecord {
        defaults: serde_json::json!({ "toolCalling": { "codeMode": false } }),
        ..Default::default()
    };
    let partial_tc = resolve_workspace_tool_calling(&partial_ws, None);
    assert!(partial_tc.deferred_tool_search);
    assert!(!partial_tc.code_mode);

    assert_eq!(
        resolve_user_profile(&ws),
        (
            "Maya".to_string(),
            "Staff Engineer".to_string(),
            "Be concise".to_string(),
            "Prefers Rust".to_string(),
        )
    );

    assert_eq!(clamp_workflow_concurrency("0", 12), 1);
    assert_eq!(clamp_workflow_concurrency("99", 12), 16);
    assert_eq!(clamp_workflow_concurrency("bad", 8), 8);
    assert_eq!(
        profile_id_from_name("  Code Reviewer!! 2  "),
        "code-reviewer-2"
    );
    assert!(model_supports_reasoning("openai:gpt-5"));
    assert!(model_supports_reasoning("codex-cli:gpt-5-codex"));
    assert!(model_supports_reasoning("anthropic:claude-sonnet-4-5"));
    assert!(model_supports_reasoning(
        "bedrock:anthropic.claude-sonnet-4-6-v1"
    ));
    assert!(!model_supports_reasoning("minimax:MiniMax-M2.5"));

    assert_eq!(resolve_draft_memory_id("   "), HOT_MEMORY_ID);
    assert_eq!(resolve_draft_memory_id("build-notes"), "build-notes");
    assert_eq!(
        build_advanced_memory_payload(None, " Build Notes ", " Short ", "project", " Use bun "),
        serde_json::json!({
            "name": "Build Notes",
            "description": "Short",
            "type": "project",
            "body": "Use bun"
        })
    );
}

#[test]
fn slice6_tool_access_mcp_connectors_and_search_helpers() {
    use crate::state::McpServerSummary;
    use crate::views::settings::connectors::{
        filter_connectors, parse_connectors, safe_external_url,
    };
    use crate::views::settings::mcp_servers::{
        auth_mode_label, compare_mcp_servers, editable_source, format_connection_line,
        server_needs_oauth, source_label,
    };
    use crate::views::settings::state::ToolAccessTab;
    use crate::views::settings::tool_access::{
        parse_marketplaces, patch_codex_search_mode, patch_local_search_fallback,
        patch_search_provider, plugin_install_params, skill_install_params,
        workspace_codex_search_mode, workspace_local_search_fallback, workspace_search_provider,
    };

    assert_eq!(
        ToolAccessTab::from_id("mcp", false),
        ToolAccessTab::McpServers
    );
    assert_eq!(
        ToolAccessTab::from_id("connectors", false),
        ToolAccessTab::Plugins
    );
    assert_eq!(
        ToolAccessTab::from_id("connectors", true),
        ToolAccessTab::Connectors
    );
    assert_eq!(
        ToolAccessTab::from_id("search", false),
        ToolAccessTab::Search
    );

    assert_eq!(
        safe_external_url(Some("https://chatgpt.com/apps")),
        Some("https://chatgpt.com/apps".to_string())
    );
    assert_eq!(safe_external_url(Some("javascript:alert(1)")), None);
    assert_eq!(safe_external_url(Some("file:///etc/passwd")), None);

    let items = parse_connectors(&[
        serde_json::json!({
            "id": "conn-1",
            "name": "GitHub",
            "description": "Repos",
            "isAccessible": true,
            "isEnabled": true,
            "installUrl": "https://chatgpt.com/g/github"
        }),
        serde_json::json!({
            "id": "conn-2",
            "name": "Slack",
            "isAccessible": false,
            "isEnabled": false,
            "installUrl": "javascript:void(0)"
        }),
    ]);
    assert_eq!(items.len(), 2);
    assert!(items[0].install_url.is_some());
    assert!(items[1].install_url.is_none());
    assert_eq!(filter_connectors(&items, "git", false).len(), 1);
    assert_eq!(filter_connectors(&items, "", true).len(), 1);

    let srv_user = McpServerSummary {
        name: "zeta".to_string(),
        enabled: true,
        transport: "http".to_string(),
        source: Some("user".to_string()),
        auth_status: Some("oauth_pending".to_string()),
        config: serde_json::json!({
            "transport": { "type": "http", "url": "https://mcp.example.com" },
            "auth": { "type": "oauth" }
        }),
        ..Default::default()
    };
    let srv_plugin = McpServerSummary {
        name: "alpha".to_string(),
        enabled: true,
        transport: "stdio".to_string(),
        source: Some("plugin".to_string()),
        config: serde_json::json!({
            "transport": { "type": "stdio", "command": "npx", "args": ["-y", "demo"] }
        }),
        ..Default::default()
    };
    assert_eq!(
        compare_mcp_servers(&srv_user, &srv_plugin),
        std::cmp::Ordering::Less
    );
    assert_eq!(source_label(srv_user.source.as_deref()), "All projects");
    assert_eq!(editable_source(srv_user.source.as_deref()), Some("user"));
    assert_eq!(editable_source(srv_plugin.source.as_deref()), None);
    assert_eq!(format_connection_line(&srv_user), "https://mcp.example.com");
    assert_eq!(format_connection_line(&srv_plugin), "npx -y demo");
    assert_eq!(auth_mode_label(&srv_user), "OAuth sign-in pending");
    assert!(server_needs_oauth(&srv_user));

    let opts = serde_json::json!({
        "openai": { "reasoningEffort": "high" },
        "codex-cli": { "webSearchBackend": "native" },
        "google": { "nativeWebSearch": false }
    });
    assert_eq!(workspace_search_provider(Some(&opts)), "exa");
    let patched = patch_search_provider(Some(&opts), "parallel");
    assert_eq!(workspace_search_provider(Some(&patched)), "parallel");
    assert_eq!(
        patched.pointer("/openai/reasoningEffort"),
        Some(&serde_json::json!("high"))
    );
    assert_eq!(
        patched.pointer("/google/nativeWebSearch"),
        Some(&serde_json::json!(false))
    );
    let fb_patched = patch_local_search_fallback(Some(&patched), "parallel");
    assert_eq!(
        workspace_local_search_fallback(Some(&fb_patched)),
        "parallel"
    );
    let mode_patched = patch_codex_search_mode(Some(&fb_patched), "live");
    assert_eq!(workspace_codex_search_mode(Some(&mode_patched)), "live");
    let pplx_patched = patch_search_provider(Some(&opts), "perplexity");
    assert_eq!(workspace_search_provider(Some(&pplx_patched)), "perplexity");
    assert_eq!(
        pplx_patched.pointer("/google/nativeWebSearch"),
        Some(&serde_json::json!(false))
    );
    let pplx_fb = patch_local_search_fallback(Some(&opts), "perplexity");
    assert_eq!(
        workspace_local_search_fallback(Some(&pplx_fb)),
        "perplexity"
    );

    assert_eq!(
        plugin_install_params(" owner/repo ", "workspace"),
        serde_json::json!({ "sourceInput": "owner/repo", "targetScope": "workspace" })
    );
    assert_eq!(
        skill_install_params(" owner/skill ", "project"),
        serde_json::json!({ "sourceInput": "owner/skill", "targetScope": "project" })
    );
    let mkts = parse_marketplaces(&[serde_json::json!({
        "id": "m1",
        "repo": "acme/tools",
        "displayName": "Acme Catalog",
        "pluginCount": 4,
        "skillCount": 9
    })]);
    assert_eq!(mkts.len(), 1);
    assert_eq!(mkts[0].display_name, "Acme Catalog");
}

#[test]
fn review_90_mcp_preserves_auth_extras_and_skills_catalog_gates_mutations() {
    use crate::state::{AppState, McpServerSummary};
    use crate::views::settings::mcp_server_draft::{
        build_mcp_server_config_with_extras, draft_extras_from_summary, draft_from_summary,
    };
    use crate::views::settings::mcp_servers::{
        effective_source, server_error_message, transport_kind_of,
    };
    use crate::views::settings::tool_access::collect_visible_skill_rows;

    let oauth_srv = McpServerSummary {
        name: "linear".to_string(),
        enabled: true,
        transport: "stdio".to_string(),
        source: Some("workspace".to_string()),
        config: serde_json::json!({
            "name": "linear",
            "source": "user",
            "icon": "https://linear.app/favicon.ico",
            "required": true,
            "retries": 2,
            "authMode": "error",
            "authMessage": "OAuth refresh failed",
            "transport": { "type": "http", "url": "https://mcp.linear.app/mcp" },
            "auth": {
                "type": "oauth",
                "scope": "read write",
                "resource": "https://api.linear.app",
                "oauthMode": "code"
            }
        }),
        ..Default::default()
    };
    assert_eq!(effective_source(&oauth_srv), "user");
    assert_eq!(transport_kind_of(&oauth_srv), "http");
    assert_eq!(
        server_error_message(&oauth_srv),
        Some("OAuth refresh failed")
    );

    let draft = draft_from_summary(&oauth_srv);
    let extras = draft_extras_from_summary(&oauth_srv);
    let (_, rebuilt) =
        build_mcp_server_config_with_extras(&draft, &extras, Some(&oauth_srv.config))
            .expect("rebuilt oauth mcp config validates");
    assert_eq!(rebuilt["required"], serde_json::json!(true));
    assert_eq!(rebuilt["retries"], serde_json::json!(2));
    assert_eq!(
        rebuilt["icon"],
        serde_json::json!("https://linear.app/favicon.ico")
    );
    assert_eq!(rebuilt["auth"]["type"], serde_json::json!("oauth"));
    assert_eq!(rebuilt["auth"]["scope"], serde_json::json!("read write"));
    assert_eq!(rebuilt["auth"]["oauthMode"], serde_json::json!("code"));

    let stdio_srv = McpServerSummary {
        name: "local-fs".to_string(),
        enabled: true,
        transport: "stdio".to_string(),
        config: serde_json::json!({
            "transport": { "type": "stdio", "command": "npx", "cwd": "/tmp/work" }
        }),
        ..Default::default()
    };
    let stdio_draft = draft_from_summary(&stdio_srv);
    let stdio_extras = draft_extras_from_summary(&stdio_srv);
    let (_, stdio_rebuilt) =
        build_mcp_server_config_with_extras(&stdio_draft, &stdio_extras, Some(&stdio_srv.config))
            .expect("rebuilt stdio cwd validates");
    assert_eq!(
        stdio_rebuilt["transport"]["cwd"],
        serde_json::json!("/tmp/work")
    );

    let state = AppState {
        skill_installations: vec![
            serde_json::json!({
                "installationId": "inst-disabled",
                "name": "disabled-skill",
                "description": "Kept visible when disabled",
                "scope": "global",
                "enabled": false,
                "writable": true,
                "state": "disabled"
            }),
            serde_json::json!({
                "installationId": "inst-shadowed",
                "name": "same-name",
                "description": "Global copy shadowed by project",
                "scope": "global",
                "enabled": true,
                "writable": true,
                "state": "shadowed",
                "shadowedByScope": "project"
            }),
            serde_json::json!({
                "installationId": "inst-project",
                "name": "same-name",
                "description": "Project copy",
                "scope": "project",
                "enabled": true,
                "writable": true,
                "state": "effective"
            }),
            serde_json::json!({
                "installationId": "inst-readonly",
                "name": "system-skill",
                "description": "Read-only skill",
                "scope": "built-in",
                "enabled": true,
                "writable": false,
                "state": "effective"
            }),
            serde_json::json!({
                "installationId": "inst-plugin",
                "name": "bundled-skill",
                "description": "Managed by plugin",
                "scope": "user",
                "enabled": true,
                "writable": false,
                "state": "effective",
                "plugin": { "pluginId": "p1", "displayName": "My Plugin" }
            }),
        ],
        ..Default::default()
    };

    let rows = collect_visible_skill_rows(&state);
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.name != "bundled-skill"));
    assert!(
        rows.iter()
            .any(|r| r.installation_id.as_deref() == Some("inst-disabled") && r.state == "disabled")
    );
    assert!(
        rows.iter()
            .any(|r| r.installation_id.as_deref() == Some("inst-shadowed") && r.state == "shadowed")
    );
    let ro = rows
        .iter()
        .find(|r| r.installation_id.as_deref() == Some("inst-readonly"))
        .expect("readonly row present");
    assert!(!ro.can_toggle());
    assert!(!ro.can_delete());
}

#[test]
fn models_page_selects_expose_accessible_names_and_desktop_tray_label_mentions_linux() {
    use crate::state::{ProviderModelSummary, ProviderSummary};

    fn render_root(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        crate::views::settings::view(s, cx, &kit).content
    }

    let mut state = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws-1".to_string()),
        ..Default::default()
    };
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Demo".to_string(),
        path: "/tmp/demo".to_string(),
        default_provider: Some("openai".to_string()),
        default_model: Some("gpt-5.4".to_string()),
        default_preferred_child_model: Some("gpt-5.4".to_string()),
        ..Default::default()
    });
    state.provider_catalog.push(ProviderSummary {
        id: "openai".to_string(),
        name: "OpenAI".to_string(),
        configured: true,
        models: vec![ProviderModelSummary {
            id: "gpt-5.4".to_string(),
            name: "GPT-5.4".to_string(),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));

    let mut rt = rune::Runtime::new(
        state,
        render_root,
        (1100.0, 900.0),
        rune::Env::new(true, 1.0),
    );
    rt.frame(0.0);

    let els = rt.elements();
    let comboboxes: Vec<_> = els.iter().filter(|e| e.role == "combobox").collect();
    assert!(
        comboboxes.len() >= 4,
        "expected 4 Models dropdown triggers, saw {}",
        comboboxes.len()
    );
    for cb in &comboboxes {
        assert!(
            cb.label.as_deref().is_some_and(|l| !l.trim().is_empty()),
            "every combobox on Settings -> Models must have a non-empty a11y label: {cb:?}"
        );
    }
    for key in [
        "models-default-provider-trigger",
        "models-default-model-trigger",
        "models-subagent-source-trigger",
        "models-subagent-preferred-trigger",
    ] {
        assert!(
            comboboxes.iter().any(|e| {
                e.key.as_deref() == Some(key)
                    && e.label.as_deref().is_some_and(|l| !l.trim().is_empty())
            }),
            "expected named combobox `{key}` on Settings -> Models"
        );
    }

    let mut desktop_state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    desktop_state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Desktop,
    ))));
    let mut rt_desktop = rune::Runtime::new(
        desktop_state,
        render_root,
        (1100.0, 900.0),
        rune::Env::new(true, 1.0),
    );
    rt_desktop.frame(0.0);
    assert!(
        rt_desktop.elements().iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("Windows/Linux system tray"))
                || e.label
                    .as_deref()
                    .is_some_and(|l| l.contains("Windows/Linux system tray"))
        }),
        "Settings -> Desktop Quick Chat tray description must mention Windows/Linux system tray"
    );
}

#[test]
fn updater_status_meta_maps_disabled_by_packaging_mode() {
    assert_eq!(
        updater_status_meta("disabled", false),
        ("Not available in dev mode", Tone::Neutral)
    );
    assert_eq!(
        updater_status_meta("disabled", true),
        ("Unavailable", Tone::Neutral)
    );
    assert_eq!(
        updater_status_meta("unavailable", false),
        ("Unavailable", Tone::Neutral)
    );
    assert_eq!(
        updater_status_meta("up-to-date", true),
        ("Up to date", Tone::Success)
    );
    assert_eq!(updater_status_meta("error", true), ("Error", Tone::Danger));
    assert_eq!(updater_status_meta("idle", false), ("Idle", Tone::Neutral));
    assert_eq!(updater_status_meta("", false), ("Idle", Tone::Neutral));
}

#[test]
fn updates_page_renders_disabled_status_and_disables_check_button() {
    fn render_root(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        crate::views::settings::view(s, cx, &kit).content
    }

    fn has_text(rt: &rune::Runtime<AppState>, needle: &str) -> bool {
        rt.elements().iter().any(|e| {
            e.text.as_deref().is_some_and(|t| t.contains(needle))
                || e.label.as_deref().is_some_and(|l| l.contains(needle))
        })
    }

    fn click_check_btn(rt: &mut rune::Runtime<AppState>) -> bool {
        let els = rt.elements();
        let btn = els
            .iter()
            .find(|e| e.key.as_deref() == Some("updates-check-btn"))
            .expect("updates-check-btn must render on Settings -> Updates");
        let was_focusable = btn.focusable;
        let [cx, cy] = [
            btn.rect[0] + btn.rect[2] * 0.5,
            btn.rect[1] + btn.rect[3] * 0.5,
        ];
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        was_focusable
    }

    #[inline(never)]
    fn assert_updates_case(
        is_packaged: bool,
        updater: Option<UpdaterState>,
        present: &[&str],
        absent: &[&str],
        click_expect: Option<(bool, bool)>,
    ) {
        let mut state = AppState {
            scene_mode: true,
            is_packaged,
            updater: updater.unwrap_or_default(),
            ..Default::default()
        };
        state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Updates,
        ))));
        let mut rt = rune::Runtime::new(
            state,
            render_root,
            (1100.0, 900.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        for needle in present {
            assert!(has_text(&rt, needle), "expected text `{needle}`");
        }
        for needle in absent {
            assert!(!has_text(&rt, needle), "unexpected text `{needle}`");
        }
        if let Some((expect_focusable, expect_check_cmd)) = click_expect {
            assert_eq!(click_check_btn(&mut rt), expect_focusable);
            if expect_check_cmd {
                assert!(
                    rt.state
                        .services
                        .emitted_native_commands
                        .iter()
                        .any(|cmd| matches!(cmd, NativeCommand::CheckForUpdates)),
                    "interactive Check for updates button must emit NativeCommand::CheckForUpdates"
                );
            } else {
                assert!(
                    rt.state.services.emitted_native_commands.is_empty(),
                    "disabled Check for updates button must not emit CheckForUpdates"
                );
            }
        }
    }

    #[inline(never)]
    fn assert_dev_summary(expected_version: &str) {
        let mut state = AppState {
            scene_mode: true,
            ..Default::default()
        };
        state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Developer,
        ))));
        let mut rt = rune::Runtime::new(
            state,
            render_root,
            (1100.0, 900.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let copy_btn = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "button" && e.label.as_deref() == Some("Copy Diagnostic Summary"))
            .expect("Copy Diagnostic Summary button must render on Settings -> Developer");
        let [dx, dy] = [
            copy_btn.rect[0] + copy_btn.rect[2] * 0.5,
            copy_btn.rect[1] + copy_btn.rect[3] * 0.5,
        ];
        rt.pointer_move(dx, dy);
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        let copied = rt
            .state
            .services
            .emitted_native_commands
            .iter()
            .find_map(|cmd| match cmd {
                NativeCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("clicking Copy Diagnostic Summary must emit NativeCommand::CopyText");
        assert!(
            copied.starts_with(expected_version),
            "Diagnostic summary `{copied}` must start with {expected_version}"
        );
    }

    // 1) Dev mode with status == "disabled" -> "Not available in dev mode" + disabled check action.
    assert_updates_case(
        false,
        Some(UpdaterState {
            status: "disabled".to_string(),
            current_version: "1.2.3".to_string(),
            ..UpdaterState::default()
        }),
        &[
            "Not available in dev mode",
            "This is a development build, so in-app update checks are disabled.",
        ],
        &[],
        Some((false, false)),
    );

    // 2) Packaged mode (.deb / missing pubkey) with status == "disabled" -> "Unavailable" + disabled check action.
    assert_updates_case(
        true,
        Some(UpdaterState {
            status: "disabled".to_string(),
            packaged: true,
            current_version: "1.2.3".to_string(),
            ..UpdaterState::default()
        }),
        &[
            "Unavailable",
            "Automatic in-app updates are unavailable for this build.",
        ],
        &["Not available in dev mode"],
        Some((false, false)),
    );

    // 3) Packaged mode with status == "idle" keeps Check for updates interactive.
    assert_updates_case(
        true,
        Some(UpdaterState {
            status: "idle".to_string(),
            packaged: true,
            current_version: "1.2.3".to_string(),
            ..UpdaterState::default()
        }),
        &["Idle"],
        &[],
        Some((true, true)),
    );

    // 4) Empty current_version on Updates and Developer summary fall back to resolve_desktop_app_version().
    let expected_version = format!(
        "Cowork Desktop v{}",
        crate::native::resolve_desktop_app_version()
    );
    assert_updates_case(true, None, &[&expected_version], &[], None);
    assert_dev_summary(&expected_version);
}

#[test]
fn build_layout_and_desktop_accent_picker_behave_cleanly() {
    use crate::theme::{self, AccentPalette};

    fn render_from_layout(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let dark = s.effective_dark(cx.system_dark());
        let (kit, tokens) = theme::build_kit_with_accent(
            dark,
            s.desktop_settings.reduced_transparency,
            s.desktop_settings.high_contrast,
            s.desktop_settings.accent_palette,
        );
        let layout = super::build_layout(s, cx, &kit, &tokens);
        rune::row()
            .w_full()
            .h_full()
            .child(rune::el().w(268.0).h_full().child(layout.sidebar))
            .child(
                rune::col()
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .child(rune::row().children(layout.header_actions))
                    .child(layout.main),
            )
    }

    fn render_shell_view(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, _) =
            theme::build_kit_with_accent(false, false, false, s.desktop_settings.accent_palette);
        super::view(s, cx, &kit).content
    }

    fn make_state(page: SettingsPageId) -> AppState {
        let mut s = AppState {
            scene_mode: true,
            active_workspace_id: Some("ws-1".to_string()),
            ..Default::default()
        };
        s.workspaces.push(WorkspaceRecord {
            id: "ws-1".to_string(),
            name: "Demo".to_string(),
            path: "/tmp/demo".to_string(),
            ..Default::default()
        });
        s.provider_catalog.push(ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            ..Default::default()
        });
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(page))));
        s
    }

    // Verify narrow-viewport search box fits cleanly without overflowing past pane edges
    // across both standalone `SplitView` and `build_layout`.
    for (label, render_fn) in [
        (
            "build_layout",
            render_from_layout as fn(&AppState, &mut rune::Cx<AppState>) -> rune::El,
        ),
        (
            "settings::view",
            render_shell_view as fn(&AppState, &mut rune::Cx<AppState>) -> rune::El,
        ),
    ] {
        let mut rt_narrow = rune::Runtime::new(
            make_state(SettingsPageId::Models),
            render_fn,
            (640.0, 820.0),
            rune::Env::new(true, 1.0),
        );
        rt_narrow.frame(0.0);
        let narrow_els = rt_narrow.elements();
        assert!(
            narrow_els
                .iter()
                .any(|e| e.key.as_deref() == Some("settings-main-pane")),
            "{label} Models must use key `settings-main-pane`"
        );
        let search_el = narrow_els
            .iter()
            .find(|e| e.label.as_deref() == Some("Filter providers and models"))
            .expect("Providers search input must render");
        assert!(
            search_el.rect[0] >= 268.0 && search_el.rect[0] + search_el.rect[2] <= 640.0 - 16.0,
            "{label} search input rect {:?} overflows 640px narrow viewport",
            search_el.rect
        );
    }

    // Verify Backup keeps the invariant `settings-main-pane` key so pages do not crossfade/ghost.
    let mut rt_backup = rune::Runtime::new(
        make_state(SettingsPageId::Backup),
        render_from_layout,
        (1100.0, 820.0),
        rune::Env::new(true, 1.0),
    );
    rt_backup.frame(0.0);
    assert!(
        rt_backup
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("settings-main-pane")),
        "Backup SettingsLayout.main must preserve invariant key `settings-main-pane`"
    );

    // Verify Desktop Accent color segmented picker updates `desktop_settings.accent_palette`
    // and produces no unlabeled focusable button elements.
    let mut rt_desktop = rune::Runtime::new(
        make_state(SettingsPageId::Desktop),
        render_from_layout,
        (1100.0, 820.0),
        rune::Env::new(true, 1.0),
    );
    rt_desktop.frame(0.0);
    let desktop_els = rt_desktop.elements();
    assert!(
        !desktop_els
            .iter()
            .any(|e| e.focusable && e.role == "button" && e.label.is_none()),
        "Desktop page must not expose unlabeled focusable buttons (e.g. accent swatch dots)"
    );
    let ochre_seg = desktop_els
        .iter()
        .find(|e| {
            e.text.as_deref() == Some("Ochre Amber") || e.label.as_deref() == Some("Ochre Amber")
        })
        .expect("Ochre Amber segment must render on Desktop -> Accent color");
    let [sx, sy] = [
        ochre_seg.rect[0] + ochre_seg.rect[2] * 0.5,
        ochre_seg.rect[1] + ochre_seg.rect[3] * 0.5,
    ];
    rt_desktop.pointer_move(sx, sy);
    rt_desktop.pointer_down(sx, sy);
    rt_desktop.pointer_up(sx, sy);
    rt_desktop.frame(0.0);
    assert_eq!(
        rt_desktop.state.desktop_settings.accent_palette,
        AccentPalette::OchreAmber
    );
    assert!(
        rt_desktop
            .elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(AccentPalette::OchreAmber.description())),
        "Desktop Accent color description must reflect updated palette"
    );

    // Verify Developer bundle actions wrap cleanly inside 1024x768 (no clipping past card border)
    // and section headings use sentence case.
    let mut rt_dev = rune::Runtime::new(
        make_state(SettingsPageId::Developer),
        render_shell_view,
        (1024.0, 768.0),
        rune::Env::new(true, 1.0),
    );
    rt_dev.frame(0.0);
    let dev_els = rt_dev.elements();
    let copy_btn = dev_els
        .iter()
        .find(|e| e.role == "button" && e.label.as_deref() == Some("Copy Diagnostic Summary"))
        .expect("Copy Diagnostic Summary button must render on Developer");
    assert!(
        copy_btn.rect[0] + copy_btn.rect[2] <= 1024.0 - 32.0,
        "Copy Diagnostic Summary {:?} overflows 1024px Developer card",
        copy_btn.rect
    );
    assert!(
        dev_els
            .iter()
            .any(|e| e.text.as_deref() == Some("Diagnostics bundle"))
            && dev_els
                .iter()
                .any(|e| e.text.as_deref() == Some("File explorer")),
        "Developer section headings must use sentence case"
    );

    // Verify Tool Access exposes a single Refresh and single empty-state CTA per tab.
    for tab in [
        super::state::ToolAccessTab::Plugins,
        super::state::ToolAccessTab::Skills,
        super::state::ToolAccessTab::Connectors,
        super::state::ToolAccessTab::Search,
    ] {
        let mut s = make_state(SettingsPageId::ToolAccess);
        s.settings_ui.tool_access_tab = tab;
        let mut rt_ta = rune::Runtime::new(
            s,
            render_shell_view,
            (1100.0, 820.0),
            rune::Env::new(true, 1.0),
        );
        rt_ta.frame(0.0);
        let els = rt_ta.elements();
        let refresh_count = els
            .iter()
            .filter(|e| e.role == "button" && e.label.as_deref() == Some("Refresh"))
            .count();
        assert_eq!(
            refresh_count, 1,
            "Tool Access {:?} tab must render exactly one Refresh button",
            tab
        );
        for cta in ["Install plugin", "Install skill", "Add connector"] {
            let cta_count = els
                .iter()
                .filter(|e| e.role == "button" && e.label.as_deref() == Some(cta))
                .count();
            assert!(
                cta_count <= 1,
                "Tool Access {:?} must not duplicate empty-state CTA `{cta}` ({cta_count})",
                tab
            );
        }
        if tab == super::state::ToolAccessTab::Search {
            assert!(
                els.iter()
                    .any(|e| e.text.as_deref() == Some("Tool providers")),
                "Search tab must use sentence-case heading `Tool providers`"
            );
        }
    }
}

#[test]
fn desktop_show_menu_bar_toggle_visibility_and_action() {
    fn render_desktop(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, tok) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        super::build_layout(s, cx, &kit, &tok).main
    }
    let make_desktop_state = |platform: DesktopPlatformOverride| {
        let mut s = AppState {
            scene_mode: true,
            menu_platform_override: Some(platform),
            ..Default::default()
        };
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Desktop,
        ))));
        s
    };

    // Hidden on macOS and Windows.
    for platform in [
        DesktopPlatformOverride::MacOs,
        DesktopPlatformOverride::Windows,
    ] {
        let mut rt_hidden = rune::Runtime::new(
            make_desktop_state(platform),
            render_desktop,
            (1100.0, 900.0),
            rune::Env::new(true, 1.0),
        );
        rt_hidden.frame(0.0);
        assert!(
            !rt_hidden.elements().iter().any(|e| {
                e.label.as_deref() == Some("Show menu bar")
                    || e.text.as_deref() == Some("Show menu bar")
                    || e.text.as_deref() == Some("When off, press Alt or F10 to show it.")
            }),
            "{platform:?} Desktop settings must not show the Linux-only menu bar toggle"
        );
    }

    // Visible and interactive on Linux.
    {
        let platform = DesktopPlatformOverride::Linux;
        let mut rt = rune::Runtime::new(
            make_desktop_state(platform),
            render_desktop,
            (1100.0, 900.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let els = rt.elements();
        assert!(
            els.iter()
                .any(|e| e.text.as_deref() == Some("When off, press Alt or F10 to show it.")),
            "{platform:?} Desktop settings must render the Show menu bar hint"
        );
        let switch = els
            .iter()
            .find(|e| e.focusable && e.label.as_deref() == Some("Show menu bar"))
            .expect("Show menu bar switch must be present on Linux");
        let [cx, cy] = [
            switch.rect[0] + switch.rect[2] * 0.5,
            switch.rect[1] + switch.rect[3] * 0.5,
        ];

        assert!(rt.state.desktop_settings.show_menu_bar);
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(
            !rt.state.desktop_settings.show_menu_bar,
            "{platform:?} clicking Show menu bar must disable desktop_settings.show_menu_bar"
        );

        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(
            rt.state.desktop_settings.show_menu_bar,
            "{platform:?} clicking Show menu bar again must re-enable desktop_settings.show_menu_bar"
        );
    }
}

fn conversation_import_fixture() -> AppState {
    let mut s = AppState {
        scene_mode: true,
        workspaces: vec![
            WorkspaceRecord::new("source", "Current", "/current", 1),
            WorkspaceRecord::new("dest", "Destination", "/destination", 1),
        ],
        active_workspace_id: Some("source".into()),
        ..Default::default()
    };
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Chats,
    ))));
    super::conversation_import::open(&mut s);
    s
}

fn import_request(s: &AppState, method: &str) -> Option<(u64, serde_json::Value)> {
    s.services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            crate::ws::WsCommand::SendRequest {
                method: sent,
                request_id,
                params,
                ..
            } if sent == method => Some((*request_id, params.clone())),
            _ => None,
        })
}

fn import_response(
    s: &mut AppState,
    workspace: &str,
    id: u64,
    method: &str,
    payload: serde_json::Value,
) {
    s.apply_store_event(crate::actions::StoreEvent::WsResponse {
        workspace_id: workspace.into(),
        request_id: id,
        method: method.into(),
        result: Ok(payload),
    });
}

fn preview_seven() -> serde_json::Value {
    serde_json::json!({"conversations": (0..7).map(|i| serde_json::json!({
        "source": "codex", "fingerprint": format!("fp{i}"), "title": format!("Conversation {i}"),
        "mapping": { "status": if i == 0 { "missing" } else { "matched" } },
        "alreadyImportedThreadId": if (2..6).contains(&i) { Some("existing") } else { None },
    })).collect::<Vec<_>>()})
}

#[test]
fn conversation_import_selects_from_all_rows_and_requires_a_valid_destination() {
    use super::conversation_import::{IMPORT, PREVIEW};
    use crate::ws::WsConnectionState;
    use rune::{El, Runtime};

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }
    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    let mut s = conversation_import_fixture();
    s.workspace_socket_by_id
        .insert("dest".into(), WsConnectionState::Connected);
    let (old, _) = import_request(&s, PREVIEW).unwrap();
    let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(true, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    click(&mut rt, "import-source-codex");
    import_response(&mut rt.state, "source", old, PREVIEW, preview_seven());
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("import-check-fp0").is_none());
    click(&mut rt, "import-source-codex");
    rt.state
        .dispatch(Action::Settings(SettingsAction::PreviewConversationImport));
    let (id, _) = import_request(&rt.state, PREVIEW).unwrap();
    let list_method = super::conversation_import::LIST_SOURCES;
    let (discovery, selection) = import_request(&rt.state, list_method).unwrap();
    assert_eq!(
        selection,
        serde_json::json!({"includeCodex":true, "includeClaudeCode":true, "includeCowork":false})
    );
    import_response(
        &mut rt.state,
        "source",
        discovery,
        list_method,
        serde_json::json!({"sources":[
            {"source":"codex", "available":true, "conversationCount":7},
            {"source":"claude-code", "available":false}
        ]}),
    );
    import_response(&mut rt.state, "source", id, PREVIEW, preview_seven());
    rt.invalidate();
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.role == "checkbox" && e.label.as_deref() == Some("Conversation 6"))
    );
    click(&mut rt, "conversation-import-submit");
    assert!(import_request(&rt.state, IMPORT).is_none());

    click(&mut rt, "import-check-fp1");
    click(&mut rt, "import-map-fp0");
    click(&mut rt, "import-destination-fp0-item1");
    click(&mut rt, "conversation-import-submit");
    let (id, params) = import_request(&rt.state, IMPORT).expect("valid selection should submit");
    assert_eq!(
        params,
        serde_json::json!({
            "includeCodex": true, "includeClaudeCode": true, "includeCowork": false,
            "selected": [{"source":"codex","fingerprint":"fp0"},{"source":"codex","fingerprint":"fp6"}],
            "mappings": {"fp0":{"kind":"fallback","workspaceId":"dest"}}, "mode":"skip-existing"
        })
    );
    let sent = rt.state.services.emitted_ws_commands.len();
    rt.state
        .dispatch(Action::Settings(SettingsAction::ExecuteConversationImport));
    assert_eq!(rt.state.services.emitted_ws_commands.len(), sent);
    import_response(
        &mut rt.state,
        "source",
        id,
        IMPORT,
        serde_json::json!({
            "imported":[{"fingerprint":"fp0","threadId":"new","workspaceId":"dest","workspacePath":"/destination"}],
            "skipped":[], "failed":[{"fingerprint":"fp6","message":"Source file moved"}], "createdWorkspaces":[]
        }),
    );
    assert!(rt.state.services.emitted_ws_commands.iter().any(|cmd| matches!(cmd,
        crate::ws::WsCommand::SendRequest { method, workspace_id, .. } if method == "thread/list" && workspace_id == "dest")));
    rt.invalidate();
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Imported 1, skipped 0, failed 1."))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Conversation 6 — Source file moved"))
    );
}

#[test]
fn conversation_import_discards_outdated_scans_and_closed_dialog_replies() {
    use super::conversation_import::{IMPORT, PREVIEW};
    let ready = serde_json::json!({"conversations":[{
        "source":"codex","fingerprint":"stale","title":"Stale","mapping":{"status":"matched"}
    }]});
    let mut s = conversation_import_fixture();
    let (first, _) = import_request(&s, PREVIEW).unwrap();
    s.dispatch(Action::Settings(SettingsAction::PreviewConversationImport));
    let (latest, _) = import_request(&s, PREVIEW).unwrap();
    import_response(&mut s, "source", first, PREVIEW, ready.clone());
    import_response(&mut s, "dest", latest, PREVIEW, ready.clone());
    s.dispatch(Action::Settings(SettingsAction::ExecuteConversationImport));
    assert!(import_request(&s, IMPORT).is_none());

    s.dispatch(Action::Navigate(NavAction::SelectWorkspace("dest".into())));
    super::conversation_import::open(&mut s);
    import_response(&mut s, "source", latest, PREVIEW, ready.clone());
    s.dispatch(Action::Settings(SettingsAction::ExecuteConversationImport));
    assert!(import_request(&s, IMPORT).is_none());
    let (dest_id, _) = import_request(&s, PREVIEW).unwrap();
    import_response(
        &mut s,
        "dest",
        dest_id,
        PREVIEW,
        serde_json::json!({"conversations":[{
            "source":"codex","fingerprint":"fresh","title":"Current","mapping":{"status":"matched"}
        }]}),
    );
    s.dispatch(Action::Settings(SettingsAction::ExecuteConversationImport));
    let (_, params) = import_request(&s, IMPORT).unwrap();
    assert_eq!(
        params["selected"],
        serde_json::json!([{"source":"codex","fingerprint":"fresh"}])
    );
}

#[test]
fn conversation_import_loads_new_destinations_after_leaving_settings() {
    use super::conversation_import::{IMPORT, PREVIEW};
    use crate::actions::StoreEvent;
    use crate::router::ViewId;

    let mut s = conversation_import_fixture();
    let (id, _) = import_request(&s, PREVIEW).unwrap();
    import_response(
        &mut s,
        "source",
        id,
        PREVIEW,
        serde_json::json!({"conversations":[{
            "source":"codex","fingerprint":"fp","title":"New project","mapping":{"status":"create"}
        }]}),
    );
    s.dispatch(Action::Settings(SettingsAction::ExecuteConversationImport));
    let (id, _) = import_request(&s, IMPORT).unwrap();
    s.dispatch(Action::Navigate(NavAction::OpenView(ViewId::Chat)));
    import_response(
        &mut s,
        "source",
        id,
        IMPORT,
        serde_json::json!({
            "imported":[{"workspaceId":"new-project","workspacePath":"/registered"}],
            "createdWorkspaces":[{"workspaceId":"new-project","path":"/registered","name":"New project"}],
            "skipped":[], "failed":[]
        }),
    );
    assert!(s.workspaces.iter().all(|w| w.id != "new-project"));
    assert!(
        s.services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(
                cmd, NativeCommand::LoadImportedWorkspaces(ids) if ids == &["new-project"]
            ))
    );
    s.apply_store_event(StoreEvent::ImportedWorkspacesLoaded(vec![
        WorkspaceRecord::new("new-project", "New project", "/registered", 1),
    ]));
    assert!(s.workspaces.iter().any(|w| w.id == "new-project"));
    assert_eq!(s.active_workspace_id.as_deref(), Some("source"));
    assert!(s.settings_ui.conversation_import.is_none());
    assert!(s.services.emitted_native_commands.iter().any(|cmd| matches!(
        cmd, NativeCommand::StartWorkspaceServer { workspace_id, path, .. } if workspace_id == "new-project" && path == "/registered"
    )));
}

#[test]
fn mcp_args_formatter_escapes_backslash_only_arguments_for_lossless_roundtrip() {
    use super::mcp_server_draft::{
        McpServerDraftExtras, build_mcp_server_config_with_extras, format_args_line,
    };

    let original = vec![
        r"C:\tools\server.js".to_string(),
        "--flag".to_string(),
        r"C:\Program Files\My App\run.exe".to_string(),
        r"trailing\".to_string(),
        "plain-arg".to_string(),
    ];
    let formatted = format_args_line(&original);
    assert_eq!(parse_args_line(&formatted).unwrap(), original);

    let summary = McpServerSummary {
        name: "win-tool".to_string(),
        transport: "stdio".to_string(),
        enabled: true,
        config: serde_json::json!({
            "transport": {
                "type": "stdio",
                "command": "node",
                "args": [r"C:\tools\server.js"],
            }
        }),
        ..Default::default()
    };
    let mut draft = draft_from_summary(&summary);
    // Edit an unrelated field and save; Windows path argument must stay intact.
    draft.enabled = false;
    let (_, config) =
        build_mcp_server_config_with_extras(&draft, &McpServerDraftExtras::default(), None)
            .expect("valid stdio config");
    assert_eq!(
        config["transport"]["args"],
        serde_json::json!([r"C:\tools\server.js"])
    );

    // Direct user input with quoted Windows paths must preserve literal backslashes before
    // ordinary characters while still honoring escaped quotes/backslashes/specials inside quotes.
    assert_eq!(
        parse_args_line(r#""C:\Users\Alice\server.js" "C:\Program Files\My App\run.exe" "say \"hi\"" "a\\b" "cost \$5""#)
            .expect("quoted Windows paths parse without dropping backslashes"),
        vec![
            r"C:\Users\Alice\server.js",
            r"C:\Program Files\My App\run.exe",
            r#"say "hi""#,
            r"a\b",
            "cost $5",
        ]
    );
}

#[test]
fn backup_page_exposes_saved_checkpoints_and_dispatches_checkpoint_actions() {
    use crate::state::{BackupCheckpointSummary, BackupSummary};
    use crate::ws::WsCommand;
    use rune::{El, Runtime};

    fn render_backup(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, tok) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::backup::view(s, &kit, &tok);
        let _ = cx;
        rune::el().w_full().h_full().child(rune_kit::root(
            rune::col()
                .w_full()
                .h_full()
                .child(rune::row().children(out.header_actions))
                .child(out.body),
            out.overlays,
        ))
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    let mut s = AppState {
        scene_mode: true,
        workspaces: vec![WorkspaceRecord {
            default_backups_enabled: true,
            ..WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1)
        }],
        active_workspace_id: Some("ws-1".into()),
        backups: vec![BackupSummary {
            id: "sess-1".into(),
            target_session_id: "sess-1".into(),
            label: "Refactor".into(),
            title: Some("Refactor".into()),
            created_at: 1_763_000_000_000,
            size_bytes: 4096,
            original_snapshot_bytes: Some(2048),
            checkpoints: vec![
                BackupCheckpointSummary {
                    id: "cp-1".into(),
                    index: 1,
                    created_at: "2026-11-20T10:00:00Z".into(),
                    trigger: "auto".into(),
                    changed: true,
                    patch_bytes: 512,
                },
                BackupCheckpointSummary {
                    id: "cp-2".into(),
                    index: 2,
                    created_at: "2026-11-20T11:00:00Z".into(),
                    trigger: "manual".into(),
                    changed: true,
                    patch_bytes: 1024,
                },
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Backup,
    ))));

    let mut rt = Runtime::new(s, render_backup, (1100.0, 820.0), rune::Env::new(true, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    // Both saved checkpoints and the original snapshot are exposed with distinct IDs.
    assert!(rt.find("backup-item-sess-1::cp-2").is_some());
    assert!(rt.find("backup-item-sess-1::cp-1").is_some());
    assert!(rt.find("backup-item-sess-1").is_some());

    // Select cp-1 and verify Inspect delta, Restore checkpoint, and Delete snapshot carry cp-1.
    click(&mut rt, "backup-item-sess-1::cp-1");
    assert_eq!(
        rt.state.settings_ui.backup_selected_id.as_deref(),
        Some("sess-1::cp-1")
    );

    click(&mut rt, "backup-create-btn");
    assert!(rt.state.services.emitted_ws_commands.iter().any(|cmd| matches!(cmd,
        WsCommand::SendRequest { method, params, .. }
            if method == "cowork/backups/workspace/checkpoint" && params["targetSessionId"] == "sess-1")));
    click(&mut rt, "backup-inspect-btn");
    assert!(
        rt.state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "cowork/backups/workspace/delta/read"
                        && params["targetSessionId"] == "sess-1"
                        && params["checkpointId"] == "cp-1"
            )),
        "expected delta/read for selected checkpoint cp-1"
    );

    click(&mut rt, "backup-restore-btn");
    assert!(rt.state.settings_ui.backup_restore_confirm_id.is_some());
    click(&mut rt, "backup-restore-confirm-confirm");
    assert!(
        rt.state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "cowork/backups/workspace/restore"
                        && params["targetSessionId"] == "sess-1"
                        && params["checkpointId"] == "cp-1"
            )),
        "expected restore to pass checkpointId cp-1 instead of restoring original snapshot"
    );

    click(&mut rt, "backup-delete-btn");
    assert_eq!(
        rt.state.settings_ui.backup_delete_confirm_id.as_deref(),
        Some("sess-1::cp-1")
    );
    click(&mut rt, "backup-delete-confirm-confirm");
    assert!(
        rt.state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "cowork/backups/workspace/deleteCheckpoint"
                        && params["targetSessionId"] == "sess-1"
                        && params["checkpointId"] == "cp-1"
            )),
        "expected deleteCheckpoint for selected checkpoint cp-1"
    );
}

#[test]
fn find_management_target_maps_secondary_one_off_chat_workspace_to_chats_group() {
    use crate::views::settings::primitives::find_management_target;

    let mut s = AppState::default();
    let project = WorkspaceRecord::new("ws-proj", "Alpha Project", "/tmp/alpha", 1);
    let mut chat_1 = WorkspaceRecord::new("ws-chat-1", "Quick Chat 1", "/tmp/chat-1", 2);
    chat_1.one_off_chat = true;
    let mut chat_2 = WorkspaceRecord::new("ws-chat-2", "Quick Chat 2", "/tmp/chat-2", 3);
    chat_2.one_off_chat = true;
    s.workspaces = vec![project, chat_1, chat_2];
    s.active_workspace_id = Some("ws-chat-2".to_string());
    s.desktop_settings.per_workspace_settings = true;

    let targets = management_targets(&s);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].id, "ws-proj");
    assert!(targets[1].is_chats);
    assert_eq!(targets[1].id, "ws-chat-1");

    // A secondary standalone chat workspace must resolve to the grouped Chats target,
    // never falling back to the first project target.
    let resolved = find_management_target(&s, &targets, Some("ws-chat-2"))
        .expect("secondary one-off chat must resolve to Chats target");
    assert!(resolved.is_chats);
    assert_eq!(resolved.label, "Chats");
    assert_eq!(resolved.id, "ws-chat-1");

    // Project targets still match directly.
    let proj_resolved = find_management_target(&s, &targets, Some("ws-proj"))
        .expect("project target must resolve directly");
    assert!(!proj_resolved.is_chats);
    assert_eq!(proj_resolved.id, "ws-proj");
}

#[test]
fn scoped_memory_dialog_uses_create_only_mode_for_new_facts_and_upsert_for_edits() {
    use crate::views::settings::memory::{
        HOT_MEMORY_ID, resolve_draft_memory_id, resolve_scoped_memory_save_mode,
    };

    // Adding a new remembered fact (including blank title -> "hot") uses create-only mode
    // so duplicates are rejected instead of silently overwriting an existing entry.
    assert_eq!(resolve_draft_memory_id(""), HOT_MEMORY_ID);
    assert_eq!(resolve_scoped_memory_save_mode(None), "create");

    // Editing an existing entry explicitly allows overwriting that entry via "upsert".
    assert_eq!(resolve_scoped_memory_save_mode(Some("hot")), "upsert");
    assert_eq!(
        resolve_scoped_memory_save_mode(Some("deploy-notes")),
        "upsert"
    );

    // Verify dispatching UpsertScopedMemory with the resolved create mode emits mode="create".
    let mut s = AppState::default();
    s.workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1));
    s.dispatch(Action::Settings(SettingsAction::UpsertScopedMemory {
        workspace_id: "ws-1".to_string(),
        scope: "workspace".to_string(),
        id: Some(resolve_draft_memory_id("")),
        content: "Remember to run checks".to_string(),
        mode: Some(resolve_scoped_memory_save_mode(None).to_string()),
    }));
    assert!(
        s.services.emitted_ws_commands.iter().any(|cmd| matches!(
            cmd,
            crate::ws::WsCommand::SendRequest { method, params, .. }
                if method == "cowork/memory/upsert"
                    && params["id"] == "hot"
                    && params["mode"] == "create"
        )),
        "expected new remembered fact to dispatch mode=\"create\" over WS"
    );
}

#[test]
fn shared_workspace_defaults_patch_preserves_three_tier_inheritance() {
    use crate::state::WorkspaceRuntime;
    use crate::views::settings::workspaces::build_shared_workspace_defaults_patch;
    use serde_json::{Value, json};

    let src = WorkspaceRecord::new("ws-src", "App", "/tmp/app", 1);
    let rt = WorkspaceRuntime {
        control_session_config: Some(json!({
            "memoryGenerationModel": "openai:gpt-4o-mini",
            "workflowMaxConcurrentAgents": 4,
            "advancedMemory": true,
            "enableMemory": true,
            "memoryRequireApproval": true,
            "observabilityEnabled": true,
        })),
        ..Default::default()
    };

    let patch = build_shared_workspace_defaults_patch(&src, Some(&rt));
    let obj = patch.as_object().expect("patch object");
    assert_eq!(
        obj.get("clearDefaultMemoryGenerationModel"),
        Some(&json!(true))
    );
    assert!(!obj.contains_key("defaultMemoryGenerationModel"));
    assert_eq!(
        obj.get("defaultWorkflowMaxConcurrentAgents"),
        Some(&Value::Null)
    );
    assert_eq!(obj.get("defaultAdvancedMemory"), Some(&Value::Null));
    assert!(!obj.contains_key("enableMemory"));
    assert!(!obj.contains_key("memoryRequireApproval"));
    assert!(!obj.contains_key("observabilityEnabled"));
}

#[test]
fn management_targets_disambiguate_duplicate_names_and_chats_collision() {
    let mut s = AppState::default();
    s.workspaces
        .push(WorkspaceRecord::new("ws-1", "api", "/work/api", 1));
    s.workspaces
        .push(WorkspaceRecord::new("ws-2", "api", "/personal/api", 2));
    s.workspaces
        .push(WorkspaceRecord::new("ws-3", "Chats", "/Users/me/Chats", 3));
    let mut one_off = WorkspaceRecord::new("ws-chat", "Chats", "/Users/me/.cowork/chats/c1", 4);
    one_off.one_off_chat = true;
    s.workspaces.push(one_off);

    let targets = management_targets(&s);
    assert_eq!(targets.len(), 4);
    let unique_labels: std::collections::HashSet<&str> =
        targets.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(
        unique_labels.len(),
        targets.len(),
        "every settings target must have a unique Select label: {:?}",
        targets.iter().map(|t| &t.label).collect::<Vec<_>>()
    );
}

#[test]
fn subagent_workspace_choices_collapses_multiple_one_off_chats_without_projects() {
    use crate::views::settings::subagents::subagent_workspace_choices;

    let mut s = AppState::default();
    let mut c1 = WorkspaceRecord::new("ws-c1", "Chats", "/tmp/c1", 1);
    c1.one_off_chat = true;
    let mut c2 = WorkspaceRecord::new("ws-c2", "Chats", "/tmp/c2", 2);
    c2.one_off_chat = true;
    s.workspaces.push(c1);
    s.workspaces.push(c2);

    let choices = subagent_workspace_choices(&s);
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].id, "ws-c1");
}

#[test]
fn mcp_server_config_edit_preserves_non_editor_base_fields() {
    use crate::views::settings::mcp_server_draft::{
        McpDraftInput, McpServerDraftExtras, build_mcp_server_config_with_extras,
    };
    use serde_json::json;

    let base = json!({
        "name": "github",
        "enabled": true,
        "timeoutMs": 60000,
        "toolTimeoutMs": 120000,
        "transport": {
            "type": "http",
            "url": "https://mcp.example.com",
            "customFlag": true
        },
        "auth": {
            "type": "oauth",
            "clientId": "cid-123",
            "scope": "repo"
        }
    });
    let draft = McpDraftInput {
        name: "github".into(),
        transport: "http".into(),
        enabled: false,
        url: "https://mcp.example.com/v2".into(),
        ..Default::default()
    };
    let extras = McpServerDraftExtras {
        auth_type: "oauth".into(),
        oauth_scope: "repo read:org".into(),
        ..Default::default()
    };

    let (_, built) = build_mcp_server_config_with_extras(&draft, &extras, Some(&base))
        .expect("valid edited config");
    assert_eq!(built["enabled"], json!(false));
    assert_eq!(built["timeoutMs"], json!(60000));
    assert_eq!(built["toolTimeoutMs"], json!(120000));
    assert_eq!(
        built["transport"]["url"],
        json!("https://mcp.example.com/v2")
    );
    assert_eq!(built["transport"]["customFlag"], json!(true));
    assert_eq!(built["auth"]["clientId"], json!("cid-123"));
    assert_eq!(built["auth"]["scope"], json!("repo read:org"));
}

#[test]
fn desktop_settings_switches_toggle_and_rerender_on_click() {
    fn render_desktop_settings(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        crate::views::settings::view(s, cx, &kit).content
    }

    let mut state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    state.desktop_settings.reduce_motion = true;
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Desktop,
    ))));

    let mut rt = rune::Runtime::new(
        state,
        render_desktop_settings,
        (1280.0, 1600.0),
        rune::Env::new(true, 1.0),
    );
    rt.frame(0.0);

    let switches: Vec<(String, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "switch")
        .map(|e| {
            let label = e.label.unwrap_or_default();
            assert!(
                !label.trim().is_empty(),
                "every Desktop settings switch must expose a non-empty a11y label"
            );
            (label, e.rect)
        })
        .collect();
    assert!(
        !switches.is_empty(),
        "Settings -> Desktop must render at least one interactive switch"
    );

    for (label, rect) in switches {
        let before: Vec<([f32; 4], [f32; 4])> =
            rt.instances.iter().map(|i| (i.rect, i.fill)).collect();
        let cx = rect[0] + rect[2] * 0.5;
        let cy = rect[1] + rect[3] * 0.5;

        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        let after_first: Vec<([f32; 4], [f32; 4])> =
            rt.instances.iter().map(|i| (i.rect, i.fill)).collect();
        assert_ne!(
            before, after_first,
            "clicking Desktop settings switch `{label}` must update rendered output (check action wiring and memo hash)"
        );

        // Restore original state so subsequent switches click at their expected positions.
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn client_sign_in_controls_follow_status_even_if_catalog_is_stale() {
    for id in ["codex-cli", "claude-sdk", "antigravity-acp"] {
        let mut summary = ProviderSummary {
            id: id.into(),
            ..Default::default()
        };
        let status = ProviderStatusSummary {
            provider: id.into(),
            connected: true,
            healthy: true,
            auth_method: Some("oauth_client".to_string()),
            ..Default::default()
        };
        assert!(is_provider_connected(&summary, Some(&status), None));
        assert_eq!(
            provider_status_badge(&summary, Some(&status)),
            ("Signed in", Tone::Success)
        );
        summary.configured = true;
        let signed_out = ProviderStatusSummary {
            provider: id.into(),
            auth_method: Some("missing".into()),
            ..Default::default()
        };
        assert!(!is_provider_connected(&summary, Some(&signed_out), None));
    }
}
#[test]
fn manage_models_google_right_click_sets_compaction_and_other_providers_do_not() {
    use crate::ws::WsConnectionState;
    use cowork_config::ModelCompactionMode;
    use rune::{El, Runtime};

    assert!(can_configure_compaction("google"));
    for other in ["openai", "anthropic", "bedrock", "lmstudio", "unknown"] {
        assert!(!can_configure_compaction(other));
    }

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    fn right_click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    let mut s = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws-1".into()),
        ..Default::default()
    };
    s.workspaces.push(WorkspaceRecord {
        id: "ws-1".into(),
        name: "Demo".into(),
        path: "/tmp/demo".into(),
        ..Default::default()
    });
    s.workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    s.provider_catalog = vec![
        ProviderSummary {
            id: "google".into(),
            name: "Google".into(),
            configured: true,
            models: vec![ProviderModelSummary {
                id: "gemini-example-model".into(),
                name: "Gemini Example".into(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        },
        ProviderSummary {
            id: "openai".into(),
            name: "OpenAI".into(),
            configured: true,
            models: vec![ProviderModelSummary {
                id: "gpt-5.4".into(),
                name: "GPT-5.4".into(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    ];
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));
    s.settings_ui.manage_models_workspace_id = s
        .resolve_management_workspace_id()
        .filter(|id| s.is_workspace_ws_connected(id))
        .map(str::to_owned);
    s.settings_ui.manage_models_provider_id = Some("google".into());

    let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(true, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .all(|e| e.text.as_deref() != Some("Compaction: Auto")),
        "badge should be absent while compaction is disabled"
    );

    // Right-click Google model row -> menu opens with Disabled and Auto.
    right_click(&mut rt, "manage-model-row-gemini-example-model");
    assert!(rt.find("manage-model-compaction-disabled").is_some());
    assert!(rt.find("manage-model-compaction-auto").is_some());

    // Clicking already-selected Disabled closes menu without emitting an RPC.
    click(&mut rt, "manage-model-compaction-disabled");
    assert!(rt.state.settings_ui.manage_models_context_menu.is_none());
    assert!(import_request(&rt.state, "cowork/provider/model/setCompaction").is_none());

    // Right-click again and choose Auto -> emits setCompaction RPC and closes menu.
    right_click(&mut rt, "manage-model-row-gemini-example-model");
    click(&mut rt, "manage-model-compaction-auto");
    assert!(rt.state.settings_ui.manage_models_context_menu.is_none());
    let (req_id, params) = import_request(&rt.state, "cowork/provider/model/setCompaction")
        .expect("expected cowork/provider/model/setCompaction RPC");
    assert_eq!(params["provider"], "google");
    assert_eq!(params["model"], "gemini-example-model");
    assert_eq!(params["compaction"], "auto");

    // Apply server catalog response containing runtimeOptions.compaction = "auto".
    import_response(
        &mut rt.state,
        "ws-1",
        req_id,
        "cowork/provider/model/setCompaction",
        serde_json::json!({
            "event": {
                "type": "provider_catalog",
                "all": [
                    {
                        "id": "google",
                        "name": "Google",
                        "defaultModel": "gemini-example-model",
                        "models": [{
                            "id": "gemini-example-model",
                            "displayName": "Gemini Example",
                            "knowledgeCutoff": "Unknown",
                            "supportsImageInput": false,
                            "runtimeOptions": { "compaction": "auto" }
                        }]
                    },
                    {
                        "id": "openai",
                        "name": "OpenAI",
                        "defaultModel": "gpt-5.4",
                        "models": [{
                            "id": "gpt-5.4",
                            "displayName": "GPT-5.4",
                            "knowledgeCutoff": "Unknown",
                            "supportsImageInput": true
                        }]
                    }
                ],
                "default": { "google": "gemini-example-model", "openai": "gpt-5.4" },
                "connected": ["google", "openai"]
            }
        }),
    );
    assert_eq!(
        rt.state.provider_catalog[0].models[0].compaction,
        ModelCompactionMode::Auto
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Compaction: Auto")),
        "Compaction: Auto badge should render once catalog updates"
    );

    // Non-Google provider rows do not open a compaction menu on right-click.
    rt.state.settings_ui.manage_models_workspace_id = rt
        .state
        .resolve_management_workspace_id()
        .filter(|id| rt.state.is_workspace_ws_connected(id))
        .map(str::to_owned);
    rt.state.settings_ui.manage_models_provider_id = Some("openai".into());
    rt.invalidate();
    rt.settle_all();
    rt.frame(0.0);
    right_click(&mut rt, "manage-model-row-gpt-5.4");
    assert!(rt.state.settings_ui.manage_models_context_menu.is_none());
    assert!(rt.find("manage-model-compaction-auto").is_none());
    // Refresh button sits on the same toolbar row as "Enable all", requests a live catalog refresh
    // (`refresh: true`), disables while in flight, and clears on response and error.
    let (_, enable_y) = rt
        .find("manage-models-enable-all-btn")
        .expect("missing Enable all button");
    let (_, refresh_y) = rt
        .find("manage-models-refresh-btn")
        .expect("missing Refresh button");
    assert!(
        (enable_y - refresh_y).abs() < 2.0,
        "Refresh button should share one toolbar row with Enable all (enable_y={enable_y}, refresh_y={refresh_y})"
    );
    click(&mut rt, "manage-models-refresh-btn");
    assert!(rt.state.is_provider_catalog_refreshing("ws-1"));
    let (refresh_req_id, refresh_params) =
        import_request(&rt.state, "cowork/provider/catalog/read")
            .expect("expected cowork/provider/catalog/read RPC");
    assert_eq!(refresh_params["refresh"], true);
    let count_before_dup = rt.state.services.emitted_ws_commands.len();
    click(&mut rt, "manage-models-refresh-btn");
    assert_eq!(
        rt.state.services.emitted_ws_commands.len(),
        count_before_dup,
        "Refresh button must ignore clicks while a refresh is already in flight"
    );
    let (_, refreshing_y) = rt
        .find("manage-models-refresh-btn")
        .expect("missing Refreshing button");
    assert!(
        (enable_y - refreshing_y).abs() < 2.0,
        "Refreshing label should still fit on one toolbar row (enable_y={enable_y}, refreshing_y={refreshing_y})"
    );
    import_response(
        &mut rt.state,
        "ws-1",
        refresh_req_id,
        "cowork/provider/catalog/read",
        serde_json::json!({
            "event": {
                "type": "provider_catalog",
                "all": [],
                "default": {},
                "connected": ["google"]
            }
        }),
    );
    assert!(!rt.state.is_provider_catalog_refreshing("ws-1"));
    rt.invalidate();
    rt.frame(0.0);

    // An error response also clears the in-flight refreshing state.
    click(&mut rt, "manage-models-refresh-btn");
    let (err_req_id, _) = import_request(&rt.state, "cowork/provider/catalog/read").unwrap();
    assert!(rt.state.is_provider_catalog_refreshing("ws-1"));
    rt.state
        .apply_store_event(crate::actions::StoreEvent::WsResponse {
            workspace_id: "ws-1".into(),
            request_id: err_req_id,
            method: "cowork/provider/catalog/read".into(),
            result: Err(crate::ws::WsRpcError {
                code: -32000,
                message: "network error".into(),
                data: None,
            }),
        });
    assert!(!rt.state.is_provider_catalog_refreshing("ws-1"));
}
#[test]
fn manage_models_row_click_toggles_anywhere_without_triggering_delete() {
    use crate::ws::{WsCommand, WsConnectionState};
    use rune::{El, Runtime};

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    fn click_key(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn count_method(s: &AppState, method: &str) -> usize {
        s.services
            .emitted_ws_commands
            .iter()
            .filter(|cmd| matches!(cmd, WsCommand::SendRequest { method: m, .. } if m == method))
            .count()
    }

    let mut s = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws-1".into()),
        ..Default::default()
    };
    s.workspaces.push(WorkspaceRecord {
        id: "ws-1".into(),
        name: "Demo".into(),
        path: "/tmp/demo".into(),
        ..Default::default()
    });
    s.workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    s.provider_catalog = vec![ProviderSummary {
        id: "google".into(),
        name: "Google".into(),
        configured: true,
        models: vec![
            ProviderModelSummary {
                id: "gemini-example-model".into(),
                name: "Gemini Example".into(),
                enabled: true,
                supports_reasoning: true,
                ..Default::default()
            },
            ProviderModelSummary {
                id: "gemini-custom-model".into(),
                name: "gemini-custom-model".into(),
                enabled: true,
                custom: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }];
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));
    s.settings_ui.manage_models_workspace_id = s
        .resolve_management_workspace_id()
        .filter(|id| s.is_workspace_ws_connected(id))
        .map(str::to_owned);
    s.settings_ui.manage_models_provider_id = Some("google".into());

    let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(true, 1.0));
    rt.settle_all();
    rt.frame(0.0);

    // 1. Clicking the center of the row (away from the checkbox) dispatches exactly one toggle.
    click_key(&mut rt, "manage-model-row-gemini-example-model");
    assert_eq!(
        count_method(&rt.state, "cowork/provider/model/setEnabled"),
        1
    );
    let (_, params) = import_request(&rt.state, "cowork/provider/model/setEnabled").unwrap();
    assert_eq!(params["models"][0]["id"], "gemini-example-model");
    assert_eq!(params["models"][0]["enabled"], false);

    // 2. Clicking directly on the checkbox also dispatches exactly one toggle (no double-fire).
    click_key(&mut rt, "manage-model-checkbox-gemini-example-model");
    assert_eq!(
        count_method(&rt.state, "cowork/provider/model/setEnabled"),
        2
    );

    // 3. Clicking the custom model's trash button asks first, then deletes without toggling
    // enabled.
    click_key(&mut rt, "manage-model-delete-gemini-custom-model");
    assert_eq!(
        count_method(&rt.state, "cowork/provider/customModel/delete"),
        0
    );
    assert_eq!(
        rt.state.settings_ui.manage_models_confirm,
        Some(super::state::ManageModelsConfirm::RemoveCustomModel(
            "gemini-custom-model".into()
        ))
    );
    rt.settle_all();
    rt.frame(0.0);
    click_key(&mut rt, "manage-models-confirm-dialog-confirm");
    assert!(rt.state.settings_ui.manage_models_confirm.is_none());
    assert_eq!(
        count_method(&rt.state, "cowork/provider/model/setEnabled"),
        2
    );
    assert_eq!(
        count_method(&rt.state, "cowork/provider/customModel/delete"),
        1
    );

    // 4. Right-clicking the row opens compaction without toggling enabled.
    let (rx, ry) = rt.find("manage-model-row-gemini-example-model").unwrap();
    rt.pointer_move(rx, ry);
    rt.secondary_down(rx, ry);
    rt.secondary_up(rx, ry);
    rt.frame(0.0);
    assert_eq!(
        count_method(&rt.state, "cowork/provider/model/setEnabled"),
        2
    );
    assert!(rt.find("manage-model-compaction-auto").is_some());
}
#[test]
fn choosing_a_retention_period_confirms_the_exact_number_of_chats_it_deletes() {
    use super::chats::choose_retention_days;

    let now_ms: i64 = 1_750_000_000_000;
    let mut s = AppState {
        now_secs: 1_750_000_000.0,
        ..Default::default()
    };
    s.desktop_settings.archived_chats_auto_delete_days = 0;
    for (id, days_ago) in [("a", 100), ("b", 40), ("c", 10)] {
        s.threads.push(ThreadRecord {
            id: id.into(),
            workspace_id: "ws-1".into(),
            archived: true,
            archived_at: Some(now_ms - days_ago * 86_400_000),
            ..Default::default()
        });
    }
    s.threads.push(ThreadRecord {
        id: "kept".into(),
        workspace_id: "ws-1".into(),
        updated_at: now_ms - 400 * 86_400_000,
        ..Default::default()
    });
    assert_eq!(s.expired_archived_chat_count(30), 2);

    choose_retention_days(&mut s, 30);
    assert_eq!(s.settings_ui.chats_confirm_retention_days, Some(30));
    assert_eq!(s.desktop_settings.archived_chats_auto_delete_days, 0);

    fn render(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
        let (kit, tokens) = crate::theme::build_kit(true, false, false);
        let page = super::chats::view(s, &kit, &tokens);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(page.body, page.overlays))
    }
    let mut rt = rune::Runtime::new(s, render, (900.0, 700.0), rune::Env::new(true, 1.0));
    for _ in 0..3 {
        rt.frame(0.016);
        rt.settle_all();
    }
    assert!(
        rt.a11y_json()
            .contains("2 chats were archived more than 30 days ago")
    );
    let (x, y) = rt.find("chats-confirm-retention-dialog-confirm").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        rt.state.desktop_settings.archived_chats_auto_delete_days,
        30
    );
    assert!(rt.state.settings_ui.chats_confirm_retention_days.is_none());

    // Nothing to delete yet: applied without a question.
    choose_retention_days(&mut rt.state, 365);
    assert!(rt.state.settings_ui.chats_confirm_retention_days.is_none());
    assert_eq!(
        rt.state.desktop_settings.archived_chats_auto_delete_days,
        365
    );
}

#[test]
fn antigravity_runtime_checks_on_expand_and_hides_download_when_system_cli_is_present() {
    use crate::ws::WsConnectionState;
    use rune::{El, Runtime};

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    let mut s = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws-1".into()),
        ..Default::default()
    };
    s.workspaces.push(WorkspaceRecord {
        id: "ws-1".into(),
        name: "Demo".into(),
        path: "/tmp/demo".into(),
        ..Default::default()
    });
    s.workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    s.provider_catalog = vec![ProviderSummary {
        id: "antigravity-acp".into(),
        name: "Antigravity ACP".into(),
        configured: true,
        ..Default::default()
    }];
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));

    let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(true, 1.0));
    rt.settle_all();
    rt.frame(0.0);

    // Expanding Antigravity ACP automatically probes local runtime status (`checkLatest: false`)
    // and hides the download button while the check is in flight.
    let (x, y) = rt
        .find("provider-toggle-antigravity-acp")
        .expect("missing antigravity provider toggle");
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    let (req_id, params) = import_request(&rt.state, "cowork/provider/runtime/status")
        .expect("expected runtime status probe on expand");
    assert_eq!(params["provider"], "antigravity-acp");
    assert_eq!(params["checkLatest"], false);
    assert!(
        rt.find("provider-runtime-download-antigravity-acp")
            .is_none()
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Checking…")),
        "badge should report Checking… while runtime probe is in flight"
    );

    // When a compatible system CLI is reported, show System and keep the download button hidden.
    import_response(
        &mut rt.state,
        "ws-1",
        req_id,
        "cowork/provider/runtime/status",
        serde_json::json!({
            "provider": "antigravity-acp",
            "status": {
                "available": true,
                "source": "system",
                "version": "1.5.32",
                "message": "Using installed Antigravity CLI 1.5.32 at /usr/local/bin/agy."
            }
        }),
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("provider-runtime-check-antigravity-acp").is_some());
    assert!(
        rt.find("provider-runtime-download-antigravity-acp")
            .is_none()
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("System"))
    );

    // When an explicit override binary is reported, also keep the download button hidden.
    rt.state.provider_runtime_status_by_id.insert(
        "antigravity-acp".into(),
        serde_json::json!({
            "available": true,
            "source": "override",
            "message": "Using configured Antigravity ACP override."
        }),
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(
        rt.find("provider-runtime-download-antigravity-acp")
            .is_none()
    );

    // When no compatible system CLI is found, the download button is shown.
    rt.state.provider_runtime_status_by_id.insert(
        "antigravity-acp".into(),
        serde_json::json!({
            "available": false,
            "source": "missing",
            "message": "Cowork-managed Antigravity ACP has not been downloaded yet."
        }),
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(
        rt.find("provider-runtime-download-antigravity-acp")
            .is_some()
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Not downloaded"))
    );
}
#[test]
fn client_login_hides_api_key_form_in_settings() {
    use crate::state::WorkspaceRuntime;
    use crate::ws::WsConnectionState;
    use rune::{El, Runtime};

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    for id in ["antigravity-acp", "claude-sdk"] {
        let mut s = AppState {
            scene_mode: true,
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.workspaces.push(WorkspaceRecord {
            id: "ws-1".into(),
            name: "Demo".into(),
            path: "/tmp/demo".into(),
            ..Default::default()
        });
        s.workspace_socket_by_id
            .insert("ws-1".into(), WsConnectionState::Connected);
        s.provider_catalog = vec![ProviderSummary {
            id: id.into(),
            name: id.into(),
            configured: true,
            ..Default::default()
        }];
        s.workspace_runtime_by_id.insert(
            "ws-1".into(),
            WorkspaceRuntime {
                provider_statuses: vec![ProviderStatusSummary {
                    provider: id.into(),
                    connected: true,
                    healthy: true,
                    auth_method: Some("oauth_client".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        s.settings_ui.expanded_provider_id = Some(id.into());

        let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(true, 1.0));
        rt.settle_all();
        rt.frame(0.0);
        let key = format!("provider-api-key-{id}");
        assert!(
            rt.find(&key).is_none(),
            "{id} should hide API key input when signed in via oauth_client"
        );
        // Client-managed account info merges into the single Runtime row with one Check again button.
        let check_buttons = rt
            .elements()
            .iter()
            .filter(|e| e.role == "button")
            .filter(|e| {
                matches!(
                    e.label.as_deref(),
                    Some("Check again" | "Check runtime" | "Check")
                )
            })
            .count();
        assert_eq!(
            check_buttons, 1,
            "{id} should render a single combined Check again button"
        );
        rt.state.services.emitted_ws_commands.clear();
        let (cx, cy) = rt
            .find(&format!("provider-runtime-check-{id}"))
            .unwrap_or_else(|| panic!("missing runtime check button for {id}"));
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(import_request(&rt.state, "cowork/provider/catalog/read").is_some());
        assert!(import_request(&rt.state, "cowork/provider/runtime/status").is_some());

        // Signing out (no oauth_client) restores the API key option.
        rt.state
            .workspace_runtime_by_id
            .get_mut("ws-1")
            .unwrap()
            .provider_statuses[0] = ProviderStatusSummary {
            provider: id.into(),
            connected: false,
            healthy: false,
            auth_method: Some("missing".into()),
            ..Default::default()
        };
        rt.invalidate();
        rt.frame(0.0);
        assert!(
            rt.find(&key).is_some(),
            "{id} should show API key input when not signed in via oauth_client"
        );
    }
}

#[test]
fn provider_preview_sort_unreachable_badge_and_placeholder() {
    let mk = |id: &str, name: &str, enabled: bool, custom: bool| ProviderModelSummary {
        id: id.into(),
        name: name.into(),
        enabled,
        custom,
        ..Default::default()
    };
    let mut models = vec![
        mk("gemini-2.5-pro", "Gemini 2.5 Pro", false, false),
        mk("gemini-4-carbon-eap", "Gemini 4 Carbon EAP", false, false),
        mk("gemini-3.8-flash", "Gemini 3.8 Flash", false, false),
        mk("gemini-3.10-flash", "Gemini 3.10 Flash", false, false),
        mk("gemini-4-neon", "Gemini 4 Neon", false, false),
        mk("gemini-4-argon", "Gemini 4 Argon", false, false),
        mk("gemini-flash-latest", "Gemini Flash Latest", false, false),
        mk("my-custom", "My Custom", false, true),
    ];

    // All disabled -> empty preview (no fallback to disabled chips).
    let (preview, hidden) = provider_model_preview(&models);
    assert!(preview.is_empty());
    assert_eq!(hidden, 0);

    // Deterministic version-descending sort, EAP & custom last, invariant to enabled flag.
    models.sort_by(compare_models_for_display);
    let ids_before: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
    assert_eq!(
        ids_before,
        vec![
            "gemini-4-argon",
            "gemini-4-neon",
            "gemini-3.10-flash",
            "gemini-3.8-flash",
            "gemini-2.5-pro",
            "gemini-flash-latest",
            "gemini-4-carbon-eap",
            "my-custom",
        ]
    );
    models[0].enabled = true;
    models[4].enabled = true;
    let ids_after: Vec<String> = filter_provider_models(&models, "")
        .into_iter()
        .map(|m| m.id.clone())
        .collect();
    assert_eq!(ids_before, ids_after);

    // Placeholder uses a model from the target provider (never hardcoded gpt-4.1-mini).
    assert_eq!(
        custom_model_placeholder("google", &models),
        "Add custom model ID (e.g. gemini-4-argon)"
    );
    assert!(
        custom_model_placeholder("google", &[]).contains("gemini-"),
        "empty google catalog should fall back to google default model"
    );

    // Unreachable catalog state overrides Connected in provider_status_badge.
    let unreachable = ProviderSummary {
        id: "google".into(),
        name: "Google".into(),
        configured: true,
        config: serde_json::json!({ "state": "unreachable", "message": "offline" }),
        ..Default::default()
    };
    let connected_status = ProviderStatusSummary {
        provider: "google".into(),
        connected: true,
        healthy: true,
        ..Default::default()
    };
    assert_eq!(
        provider_status_badge(&unreachable, Some(&connected_status)),
        ("Unreachable", Tone::Warning)
    );
}

#[test]
fn manage_models_refresh_preserves_width_focus_and_google_settings_hides_search_tabs() {
    use crate::ws::WsConnectionState;
    use rune::{El, Runtime};

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        rune::el()
            .w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    let mut s = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws-1".into()),
        ..Default::default()
    };
    s.workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    s.workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    s.provider_catalog = vec![ProviderSummary {
        id: "google".into(),
        name: "Google".into(),
        configured: true,
        models: (1..=8)
            .map(|i| ProviderModelSummary {
                id: format!("gemini-{i}.0-flash"),
                name: format!("Gemini {i}.0 Flash"),
                enabled: false,
                built_in_reasoning: i == 2,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }];
    s.settings_ui.expanded_provider_id = Some("google".into());
    s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));

    let mut rt = Runtime::new(s, render, (1100.0, 820.0), rune::Env::new(false, 1.0));
    rt.settle_all();
    rt.frame(0.0);

    // Search bar renders above Connected providers; Google hides Exa/Parallel/Perplexity tabs
    // and shows the Manage search keys link + empty-enabled hint.
    let tree = rt.a11y_json();
    assert!(!tree.contains("Exa API key"));
    assert!(rt.find("provider-manage-search-keys-google").is_some());
    assert!(tree.contains("No models enabled."));
    let search_y = rt.presented("providers-search-bar").unwrap().0[1];
    let connected_y = rt
        .elements()
        .iter()
        .find(|e| e.text.as_deref() == Some("Connected providers"))
        .expect("missing Connected providers heading")
        .rect[1];
    assert!(
        search_y < connected_y,
        "search_y={search_y} >= connected_y={connected_y}"
    );

    // Open Manage Google models dialog.
    rt.state.settings_ui.manage_models_workspace_id = Some("ws-1".into());
    rt.state.settings_ui.manage_models_provider_id = Some("google".into());
    rt.invalidate();
    rt.settle_all();
    rt.frame(0.0);

    // 5 full two-line rows fit cleanly without slicing the 5th row.
    let frame = rt.presented("manage-models-list-frame").unwrap().0;
    let row5 = rt.presented("manage-model-row-gemini-4.0-flash").unwrap().0;
    assert!(
        row5[1] + row5[3] <= frame[1] + frame[3] - 4.0,
        "5th row sliced: row5={row5:?} frame={frame:?}"
    );
    let reasoning_badges = rt
        .elements()
        .iter()
        .filter(|e| e.text.as_deref() == Some("Reasoning"))
        .count();
    assert_eq!(
        reasoning_badges, 1,
        "built_in_reasoning badge should show for gemini-2.0-flash only"
    );

    // Clicking Refresh sends provider-scoped request, keeps constant width, and keeps focus off search.
    let refresh_before = rt.presented("manage-models-refresh-btn").unwrap().0;
    let enable_before = rt.presented("manage-models-enable-all-btn").unwrap().0;
    let (rx, ry) = rt.find("manage-models-refresh-btn").unwrap();
    rt.pointer_move(rx, ry);
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    let (_, params) = import_request(&rt.state, "cowork/provider/catalog/read")
        .expect("expected catalog/read RPC");
    assert_eq!(params["provider"], "google");
    assert!(
        rt.state
            .is_provider_catalog_refreshing_for("ws-1", "google")
    );
    assert!(
        !rt.state
            .is_provider_catalog_refreshing_for("ws-1", "openai")
    );
    let refresh_after = rt.presented("manage-models-refresh-btn").unwrap().0;
    let enable_after = rt.presented("manage-models-enable-all-btn").unwrap().0;
    assert!(
        (refresh_before[2] - refresh_after[2]).abs() < 1.0,
        "refresh button width changed: {refresh_before:?} -> {refresh_after:?}"
    );
    assert!(
        (enable_before[0] - enable_after[0]).abs() < 1.0,
        "toolbar shifted on refresh: {enable_before:?} -> {enable_after:?}"
    );
    assert!(
        !rt.state.settings_ui.models_search_edit.focused,
        "focus must not jump into search input when Refresh starts"
    );
}
