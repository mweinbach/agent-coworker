//! Workspace-scoped controls shared by Models and Behavior. Credentials stay in the server.
use crate::actions::{Action, SettingsAction};
use crate::state::{AppState, WorkspaceRecord};
use crate::theme::ThemeTokens;
use crate::views::base::{SettingRow, secondary_button};
use rune::{El, col, text};
use rune_kit::Kit;
use serde_json::{Value, json};

const CHECK: &str = "cowork/provider/capabilities/check";
const REUSE: &str = "cowork/provider/auth/copyApiKey";

#[derive(Clone, Debug)]
struct Operation {
    workspace: String,
    target: Value,
    pending: Option<u64>,
    message: String,
    failed: bool,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct ProviderChecks {
    endpoint: Option<Operation>,
    reuse: Option<Operation>,
}

impl ProviderChecks {
    fn slot(&mut self, method: &str) -> &mut Option<Operation> {
        if method == CHECK {
            &mut self.endpoint
        } else {
            &mut self.reuse
        }
    }
}

fn start(s: &mut AppState, workspace: &str, method: &'static str, target: Value) {
    let id = s.send_ws_request_with_timeout(workspace, method, target.clone(), Some(60_000), false);
    *s.settings_ui.provider_checks.slot(method) = Some(Operation {
        workspace: workspace.into(),
        target,
        pending: Some(id),
        message: String::new(),
        failed: false,
    });
}

fn describe(v: &Value) -> String {
    let caps = &v["capabilities"];
    let path = |key: &str| match caps[key].as_str() {
        Some("openAiResponses") => "OpenAI Responses",
        Some("openRouterResponses") => "OpenRouter Responses",
        Some("anthropicBm25") => "Anthropic BM25",
        Some("anthropicRegex") => "Anthropic regex",
        Some("anthropicCodeExecution20260120") => "Anthropic code execution",
        Some("codexCodeMode") => "Codex code mode",
        Some(other) => other,
        None => "Cowork harness",
    };
    let source = match caps["source"].as_str() {
        Some("endpointCheck") => "Endpoint response",
        Some("runtimeFallback") => "Runtime fallback",
        _ => "Provider defaults",
    };
    let mut description = format!(
        "{source} · {} · {}\nTool search — {}\nProgrammatic calls — {}",
        v["provider"].as_str().unwrap_or_default(),
        v["model"].as_str().unwrap_or_default(),
        path("nativeToolSearch"),
        path("nativeProgrammaticToolCalling")
    );
    if let Some(detail) = caps["detail"].as_str().filter(|s| !s.is_empty()) {
        description.push('\n');
        description.extend(detail.chars().take(512));
    }
    description
}

impl AppState {
    pub(crate) fn handle_provider_response(
        &mut self,
        workspace: &str,
        id: u64,
        method: &str,
        result: &Value,
    ) -> bool {
        if !matches!(method, CHECK | REUSE) {
            return false;
        }
        let Some(op) = self
            .settings_ui
            .provider_checks
            .slot(method)
            .as_mut()
            .filter(|o| o.workspace == workspace && o.pending == Some(id))
        else {
            return true;
        };
        op.pending = None;
        if method == CHECK {
            op.failed = !result["capabilities"].is_object();
            op.message = if op.failed {
                "The provider returned no capability details.".into()
            } else {
                describe(result)
            };
        } else {
            let event = &result["event"];
            op.failed = event["ok"] != true;
            op.message = event["message"]
                .as_str()
                .unwrap_or("Unable to reuse the saved key.")
                .to_owned();
            if !op.failed {
                self.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                    workspace_id: workspace.into(),
                }));
            }
        }
        true
    }

    pub(crate) fn handle_provider_error(
        &mut self,
        workspace: &str,
        id: u64,
        method: &str,
        message: &str,
    ) -> bool {
        if !matches!(method, CHECK | REUSE) {
            return false;
        }
        if let Some(op) = self
            .settings_ui
            .provider_checks
            .slot(method)
            .as_mut()
            .filter(|o| o.workspace == workspace && o.pending == Some(id))
        {
            op.pending = None;
            op.failed = true;
            op.message = message.chars().take(400).collect();
        }
        true
    }
}

pub(super) fn endpoint(
    s: &AppState,
    ws: &WorkspaceRecord,
    strategy: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let target = json!({"cwd":ws.path,"provider":ws.default_provider,"model":ws.default_model,"strategy":strategy,"refresh":true});
    let mut params = target;
    params.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    let op = s
        .settings_ui
        .provider_checks
        .endpoint
        .as_ref()
        .filter(|o| o.workspace == ws.id && o.target == params);
    let pending = op.is_some_and(|o| o.pending.is_some());
    let workspace = ws.id.clone();
    let label = if pending {
        "Checking…"
    } else {
        "Check endpoint"
    };
    let hint = op
        .map(|o| o.message.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Check which tool features the current provider and model support.");
    SettingRow::new("Endpoint capabilities")
        .description(hint.to_owned())
        .control(
            secondary_button(label)
                .disabled(pending)
                .on_press(move |s: &mut AppState| start(s, &workspace, CHECK, params.clone()))
                .build(k),
        )
        .build(k, t)
}

pub(super) fn reuse(
    s: &AppState,
    ws: &WorkspaceRecord,
    provider: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let (source, label) = match provider {
        "opencode-zen" => ("opencode-go", "Use OpenCode Go key"),
        "opencode-go" => ("opencode-zen", "Use OpenCode Zen key"),
        _ => return None,
    };
    let has_key = s
        .workspace_runtime_by_id
        .get(&ws.id)?
        .provider_statuses
        .iter()
        .any(|st| {
            st.provider == source
                && st
                    .saved_api_key_mask
                    .as_ref()
                    .or_else(|| st.saved_api_key_masks.get("api_key"))
                    .is_some_and(|mask| !mask.trim().is_empty())
        });
    if !has_key {
        return None;
    }
    let target = json!({"cwd":ws.path,"provider":provider,"sourceProvider":source});
    let op = s
        .settings_ui
        .provider_checks
        .reuse
        .as_ref()
        .filter(|o| o.workspace == ws.id && o.target == target);
    let pending = op.is_some_and(|o| o.pending.is_some());
    let workspace = ws.id.clone();
    let mut group = col().w_full().gap(6.).child(
        secondary_button(if pending { "Connecting…" } else { label })
            .disabled(pending)
            .on_press(move |s: &mut AppState| start(s, &workspace, REUSE, target.clone()))
            .build(k),
    );
    if let Some(op) = op.filter(|o| !o.message.is_empty()) {
        group = group.child(
            text(op.message.clone())
                .font(t.ui_small)
                .color(if op.failed { t.danger } else { t.text_muted })
                .wrap(),
        );
    }
    Some(group)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reuse_is_an_explicit_workspace_request_without_credentials() {
        use crate::state::ProviderStatusSummary;
        use crate::ws::WsCommand;
        fn render(s: &AppState, _: &mut rune::Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            reuse(s, &s.workspaces[0], "opencode-zen", &k, &t).unwrap_or_else(rune::el)
        }

        let mut state = AppState {
            scene_mode: true,
            workspaces: vec![WorkspaceRecord::new("ws", "Project", "/project", 1)],
            active_workspace_id: Some("ws".into()),
            ..Default::default()
        };
        state
            .workspace_runtime_by_id
            .entry("ws".into())
            .or_default()
            .provider_statuses
            .push(ProviderStatusSummary {
                provider: "opencode-go".into(),
                saved_api_key_mask: Some("masked".into()),
                ..Default::default()
            });
        let mut rt = rune::Runtime::new(state, render, (430., 120.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.state.settings_ui.provider_checks.reuse.is_none());
        let rect = rt
            .elements()
            .iter()
            .find(|e| {
                e.text.as_deref() == Some("Use OpenCode Go key")
                    || e.label.as_deref() == Some("Use OpenCode Go key")
            })
            .unwrap()
            .rect;
        let (x, y) = (rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        let params = rt
            .state
            .services
            .emitted_ws_commands
            .iter()
            .find_map(|cmd| match cmd {
                WsCommand::SendRequest {
                    workspace_id,
                    method,
                    params,
                    ..
                } if workspace_id == "ws" && method == REUSE => Some(params),
                _ => None,
            });
        assert_eq!(
            params,
            Some(
                &json!({"cwd":"/project","provider":"opencode-zen","sourceProvider":"opencode-go"})
            )
        );
    }

    #[test]
    fn only_the_active_workspace_and_latest_request_can_finish_a_check() {
        let mut s = AppState::default();
        start(&mut s, "w", CHECK, json!({"model":"first"}));
        let first = s
            .settings_ui
            .provider_checks
            .endpoint
            .as_ref()
            .unwrap()
            .pending
            .unwrap();
        start(&mut s, "w", CHECK, json!({"model":"second"}));
        let id = s
            .settings_ui
            .provider_checks
            .endpoint
            .as_ref()
            .unwrap()
            .pending
            .unwrap();
        s.handle_provider_error("w", first, CHECK, "old error");
        s.handle_provider_error("other", id, CHECK, "other error");
        assert_eq!(
            s.settings_ui
                .provider_checks
                .endpoint
                .as_ref()
                .unwrap()
                .pending,
            Some(id)
        );
        s.handle_provider_response("w",id,CHECK,&json!({"provider":"openai","model":"second","capabilities":{"nativeToolSearch":"openAiResponses"}}));
        let result = s.settings_ui.provider_checks.endpoint.as_ref().unwrap();
        assert_eq!(result.pending, None);
        assert!(
            result.message.contains("OpenAI Responses")
                && result.message.contains("Cowork harness")
        );
    }
}
