//! The subagent detail view: a read-only side drawer for one spawned child agent. A back chevron
//! and the agent's title head it; then the prompt it was started with (a soft card of markdown,
//! clamped to a few lines with a fade and "Show more"), a quiet "Model …" metadata line, and the
//! agent's own transcript with its trace in the same style as the main feed.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

use rune::{Cursor, El, col, icon, memo, row, spacer, text};
use rune_kit::Kit;

use crate::actions::{Action, ChatAction};
use crate::state::{AppState, FeedItem, FeedMessageRole, ThreadAgentSummary};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::ToolbarButton;
use crate::views::base::trace::BACK_CHEVRON;

use super::activity::extract_child_agent_ref;
use super::attachments::shared_waker_image_cache;
use super::components::{StatusPresentation, status_presentation};
use super::feed::{ChatFeedProps, FeedSource, build_chat_feed, compute_feed_surface_version};
use super::icons;
use super::markdown::{MarkdownHooks, desktop_markdown};
use super::model::{StepKind, agent_prompt, is_active_child_agent, step_kind};

static EMPTY_ERRORS: LazyLock<HashMap<String, String>> = LazyLock::new(HashMap::new);

/// Height the prompt card's text is clamped to until "Show more".
const PROMPT_CLAMP_HEIGHT: f32 = 160.0;
/// Prompts longer than this (characters or lines) clamp; shorter ones show whole.
const PROMPT_CLAMP_CHARS: usize = 320;
const PROMPT_CLAMP_LINES: usize = 5;

/// Builds the subagent detail drawer when `AppState::agent_viewer` is active.
pub fn build_agent_run_drawer(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    chat_view_width: Option<f32>,
) -> Option<El> {
    let viewer = s.agent_viewer.as_ref()?;
    let rt = s.thread_runtime_by_id.get(&viewer.thread_id);
    let child_rt = s.thread_runtime_by_id.get(&viewer.agent_id);
    let agent = rt.and_then(|r| r.agents.iter().find(|a| a.agent_id == viewer.agent_id));
    let raw_feed: &[FeedItem] = child_rt
        .map(|r| r.feed.as_slice())
        .filter(|items| !items.is_empty())
        .or_else(|| {
            rt.and_then(|r| r.agent_run_feeds.get(&viewer.agent_id))
                .map(Vec::as_slice)
        })
        .unwrap_or(&[]);

    let thread = s.threads.iter().find(|th| th.id == viewer.thread_id);
    let workspace = thread.and_then(|th| s.workspaces.iter().find(|w| w.id == th.workspace_id));
    let workspace_id = thread.map(|th| th.workspace_id.as_str());
    let workspace_path = workspace.map(|w| w.path.as_str());

    let title = resolve_agent_title(&viewer.title, agent);
    let is_active = agent.is_some_and(is_active_child_agent)
        || child_rt.is_some_and(|r| r.streaming || r.active_turn_id.is_some());
    let is_hydrating = child_rt.is_some_and(|r| r.hydrating) || (is_active && raw_feed.is_empty());
    let prompt = rt
        .and_then(|r| find_agent_prompt(&r.feed, &r.agents, &viewer.agent_id))
        .or_else(|| first_user_message(raw_feed));
    let prompt_open = s.chat_ui.expanded_agent_prompts.contains(&viewer.agent_id);
    let model_name = agent
        .and_then(|a| a.model.as_deref())
        .map(|id| model_display_name(s, id));
    let overlay_w = chat_view_width
        .filter(|&w| w < 820.0)
        .map(|w| (w - 32.0).clamp(280.0, 432.0));
    let agent_feed_key = format!("agent:{}", viewer.agent_id);
    let feed_props = ChatFeedProps {
        thread_key: &agent_feed_key,
        source: FeedSource::AgentRun {
            thread_id: viewer.thread_id.clone(),
            agent_id: viewer.agent_id.clone(),
        },
        thread_busy: is_active,
        hydrating: is_hydrating,
        transcript_only: false,
        disconnected: false,
        reconnecting: false,
        interaction_errors: &EMPTY_ERRORS,
        workspace_id,
        workspace_path,
        external_cache: shared_waker_image_cache(s.services.waker.as_ref()),
        is_agent_viewer: true,
        scroll_area_key: "agent-feed-area",
        viewport_key: "agent-feed-scroll",
        frame_key: "agent-feed-frame",
    };

    let build_drawer = || {
        let status = resolve_agent_status(agent, is_active);
        let back = ToolbarButton::new(&BACK_CHEVRON, "Close subagent viewer")
            .on_click(|s: &mut AppState| {
                s.dispatch(Action::Chat(ChatAction::CloseAgentViewer));
            })
            .build(k, t)
            .key("agent-viewer-close");
        let header = row()
            .key("agent-viewer-header")
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(6.0)
            .px(10.0)
            .h(layout::PANE_HEADER_HEIGHT + 8.0)
            .child(back)
            .child(
                text(title.clone())
                    .role("heading")
                    .font(t.body_lg)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            );

        let mut intro = col()
            .key("agent-viewer-intro")
            .w_full()
            .min_w(0.0)
            .gap(layout::SPACE_MD)
            .px(layout::SPACE_LG)
            .pt(layout::SPACE_XS)
            .pb(layout::SPACE_SM);
        if let Some(prompt) = prompt {
            intro = intro.child(build_prompt_card(
                s,
                k,
                t,
                &viewer.agent_id,
                prompt,
                prompt_open,
                workspace_id,
                workspace_path,
            ));
        }
        intro = intro.child(
            text(format_agent_metadata(agent, &status, model_name.as_deref()))
                .key("agent-viewer-meta")
                .font(t.body)
                .color(t.text_muted)
                .truncate()
                .w_full(),
        );
        if let Some(err) = agent
            .and_then(|a| a.error.as_deref())
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            intro = intro.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(layout::SPACE_SM)
                    .child(icon(&icons::ALERT, 14.0).color(t.danger).mt(3.0))
                    .child(
                        text(err.to_string())
                            .font(t.body)
                            .color(t.danger)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            );
        }

        let body = if raw_feed.is_empty() {
            intro = intro.child(
                text(if is_hydrating && !is_active {
                    "Loading activity…"
                } else {
                    "No activity yet"
                })
                .key("agent-viewer-empty")
                .font(t.body)
                .color(t.text_muted),
            );
            spacer()
        } else {
            build_chat_feed(s, k, t, &feed_props)
        };

        let mut drawer = col()
            .h_full()
            .min_h(0.0)
            .fill(if overlay_w.is_some() {
                t.popover_bg
            } else {
                t.panel_bg
            })
            .border_sides([0.0, 0.0, 0.0, 1.0], t.border_muted)
            .child(header)
            .child(intro)
            .child(body);
        drawer = if let Some(w) = overlay_w {
            drawer.w(w).border(1.0, t.border_strong)
        } else {
            drawer.w(432.0).min_w(340.0).max_w(480.0)
        };
        drawer
    };

    let drawer = match compute_feed_surface_version(s, t, &feed_props) {
        Some(feed_ver) => {
            let mut h = DefaultHasher::new();
            (
                feed_ver,
                &viewer.thread_id,
                &viewer.agent_id,
                &title,
                agent,
                is_active,
                is_hydrating,
                raw_feed.is_empty(),
                overlay_w.map(f32::to_bits),
            )
                .hash(&mut h);
            (prompt, prompt_open, &model_name).hash(&mut h);
            memo("agent-run-viewer", h.finish(), build_drawer)
        }
        None => build_drawer().key("agent-run-viewer"),
    };
    Some(drawer)
}

/// The prompt card: soft gray, rounded, markdown; a long prompt is clamped to a few lines that
/// fade out above a "Show more" toggle.
#[allow(clippy::too_many_arguments)]
fn build_prompt_card(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    agent_id: &str,
    prompt: &str,
    open: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
) -> El {
    let long =
        prompt.chars().count() > PROMPT_CLAMP_CHARS || prompt.lines().count() > PROMPT_CLAMP_LINES;
    let md = desktop_markdown(
        k,
        t,
        prompt,
        &format!("agent-prompt:{agent_id}"),
        false,
        false,
        s.effective_reduce_motion(),
        workspace_id,
        workspace_path,
        &[],
        None,
        MarkdownHooks::default(),
    );
    let mut text_box = col().key("prompt-text").w_full().min_w(0.0).child(md);
    if long && !open {
        text_box = text_box
            .max_h(PROMPT_CLAMP_HEIGHT)
            .clip_fade(0.0, 0.0, 0.0, 40.0);
    }
    let mut card = col()
        .key("agent-viewer-prompt")
        .w_full()
        .min_w(0.0)
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_LG)
        .py(14.0)
        .radius(layout::RADIUS_LG)
        .fill(t.fill_soft)
        .child(text_box);
    if long {
        let toggle_id = agent_id.to_string();
        let toggle = text(if open { "Show less" } else { "Show more" })
            .key("prompt-toggle")
            .font(k.ty.ui_medium)
            .color(t.text_base)
            .role("button")
            .expanded(open)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                if !s.chat_ui.expanded_agent_prompts.remove(&toggle_id) {
                    s.chat_ui.expanded_agent_prompts.insert(toggle_id.clone());
                }
            });
        card = card.child(toggle);
    }
    card
}

/// The prompt the parent thread started `agent_id` with, from its spawning tool call.
fn find_agent_prompt<'a>(
    feed: &'a [FeedItem],
    agents: &[ThreadAgentSummary],
    agent_id: &str,
) -> Option<&'a str> {
    feed.iter().rev().find_map(|item| match item {
        FeedItem::Tool {
            tool_name,
            input,
            output,
            ..
        } if step_kind(tool_name) == StepKind::Subagent => {
            let (id, _) = extract_child_agent_ref(tool_name, input, output.as_ref(), agents)?;
            (id == agent_id).then(|| agent_prompt(input)).flatten()
        }
        _ => None,
    })
}

/// The first user message of the agent's own transcript: its prompt when no spawning call
/// recorded one.
fn first_user_message(feed: &[FeedItem]) -> Option<&str> {
    feed.iter().find_map(|item| match item {
        FeedItem::Message {
            role: FeedMessageRole::User,
            content,
            ..
        } if !content.trim().is_empty() => Some(content.as_str()),
        _ => None,
    })
}

/// A model's catalog name ("Claude Sonnet 4.5"), or its id when the catalog doesn't list it.
fn model_display_name(s: &AppState, model_id: &str) -> String {
    s.provider_catalog
        .iter()
        .flat_map(|p| p.models.iter())
        .find(|m| m.id == model_id)
        .map_or_else(|| model_id.to_string(), |m| m.name.clone())
}

fn resolve_agent_title(viewer_title: &str, agent: Option<&ThreadAgentSummary>) -> String {
    let trimmed = viewer_title.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(a) = agent {
        if let Some(t) = a.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return t.to_string();
        }
        if let Some(n) = a
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return n.to_string();
        }
        let name = a.name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    "Subagent".to_string()
}

fn resolve_agent_status(agent: Option<&ThreadAgentSummary>, is_active: bool) -> StatusPresentation {
    if is_active {
        return status_presentation("running");
    }
    agent.map_or_else(
        || StatusPresentation {
            label: "Subagent".to_string(),
            ..status_presentation("unknown")
        },
        |agent| status_presentation(&agent.status),
    )
}

/// The quiet metadata line: status, "Model …", role, depth and usage.
fn format_agent_metadata(
    agent: Option<&ThreadAgentSummary>,
    status: &StatusPresentation,
    model_name: Option<&str>,
) -> String {
    let mut parts = vec![status.label.clone()];
    if let Some(model) = model_name.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("Model {model}"));
    }
    if let Some(a) = agent {
        if let Some(role) = a.role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(role.to_string());
        }
        if a.depth > 0 {
            parts.push(format!("depth {}", a.depth));
        }
        if let Some(usage) = a
            .usage_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(usage.to_string());
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ToolRunStatus;
    use serde_json::json;

    #[test]
    fn resolve_agent_metadata_and_status_handles_running_and_completed() {
        let running = ThreadAgentSummary {
            agent_id: "a1".into(),
            name: "worker".into(),
            role: Some("explorer".into()),
            depth: 1,
            status: "running".into(),
            model: Some("gpt-5".into()),
            usage_label: Some("4.2k tok".into()),
            ..Default::default()
        };
        let status = resolve_agent_status(Some(&running), true);
        assert_eq!(status.label, "Running");
        assert_eq!(
            format_agent_metadata(Some(&running), &status, Some("GPT-5")),
            "Running · Model GPT-5 · explorer · depth 1 · 4.2k tok"
        );

        let done = ThreadAgentSummary {
            status: "completed".into(),
            completed_at: Some(10),
            ..running
        };
        assert_eq!(resolve_agent_status(Some(&done), false).label, "Completed");
    }

    #[test]
    fn agent_prompt_comes_from_the_spawning_tool_call() {
        let feed = vec![FeedItem::Tool {
            id: "t1".into(),
            tool_name: "spawn_agent".into(),
            title: None,
            call_id: None,
            status: ToolRunStatus::Completed,
            input: json!({ "prompt": "Migrate the shell views." }),
            output: Some(json!({ "agentId": "sub-1" })),
            error: None,
            diff: None,
            streaming: false,
            timestamp_ms: 1,
            completed_at_ms: None,
            output_truncated: false,
        }];
        assert_eq!(
            find_agent_prompt(&feed, &[], "sub-1"),
            Some("Migrate the shell views.")
        );
        assert_eq!(find_agent_prompt(&feed, &[], "sub-2"), None);
    }
}
