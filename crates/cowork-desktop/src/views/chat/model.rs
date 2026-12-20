//! Pure presentation logic for chat feeds, tool cards, `@`-mentions, transcripts, and prompts.
//!
//! Ported from `apps/desktop/src/ui/chat/` (`activityGroups.ts`, `agentRunTranscript.ts`,
//! `chatLogic.ts`, `composerMentions.ts`, `feedMessageParsing.ts`, `feedWindow.ts`,
//! `toolCards/toolCardFormatting.ts`) and `src/shared/toolCardFormatting.ts`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use base64::Engine;
use chrono::{DateTime, Datelike, Local, TimeZone};
use cowork_protocol::code_mode::{
    ParsedCodeModeCall, code_mode_parent_item_id, code_mode_root_item_id, extract_code_mode_calls,
    is_code_mode_tool_name, is_code_mode_wait_tool_name,
};
use cowork_protocol::{TurnAttachmentInputPart, TurnReference};
use rune_kit::diff::{self, FileDiff};
use serde_json::Value;

pub(super) use crate::state::feed_item_id as item_id;
use crate::state::{
    AppState, ChatInteraction, FeedItem, FeedMessageRole, PendingSteerState, PluginSummary,
    ReasoningEffortValue, SkillSummary, ThreadAgentSummary, ToolRunStatus, WorkspaceRuntime,
};

/// Hidden turn text sent when retrying a failed tool call (`src/shared/chatRetry.ts`).
pub const HIDDEN_RETRY_TURN_PROMPT: &str = "Continue from where the previous turn stopped. Retry the failed step only if it is still necessary, then finish the user's request.";

/// Sentinel answer sent when the user skips an interactive `ask` prompt (`src/shared/ask.ts`).
pub const ASK_SKIP_TOKEN: &str = "[skipped]";

/// Maximum skill/plugin `@` references included on a single turn.
pub const MAX_TURN_REFERENCES: usize = 32;

/// One starter suggestion pill shown on `NewChatLanding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarterPrompt {
    pub id: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
    pub prompt: &'static str,
}

const WORKSPACE_STARTER_PROMPTS: [StarterPrompt; 4] = [
    StarterPrompt {
        id: "summarize-repo",
        label: "Summarize this repo",
        detail: "Get oriented in the codebase",
        prompt: "Summarize this repository: structure, main technologies, and how to get started.",
    },
    StarterPrompt {
        id: "explain-folder",
        label: "Explain this folder",
        detail: "Understand how the pieces connect",
        prompt: "Explain the current folder: purpose, important files, and how pieces connect.",
    },
    StarterPrompt {
        id: "find-bugs",
        label: "Find rough edges",
        detail: "Spot bugs and brittle behavior",
        prompt: "Scan the workspace for rough edges, bugs, or brittle spots worth fixing next.",
    },
    StarterPrompt {
        id: "write-tests",
        label: "Suggest tests",
        detail: "Protect the behavior that matters",
        prompt: "Suggest high-value tests for the most important behavior in this workspace.",
    },
];

const QUICK_STARTER_PROMPTS: [StarterPrompt; 4] = [
    StarterPrompt {
        id: "draft-plan",
        label: "Draft a plan",
        detail: "Turn an idea into next steps",
        prompt: "Help me turn an idea into a clear, actionable plan.",
    },
    StarterPrompt {
        id: "brainstorm",
        label: "Brainstorm options",
        detail: "Explore approaches and trade-offs",
        prompt: "Help me brainstorm several approaches and compare their trade-offs.",
    },
    StarterPrompt {
        id: "polish-writing",
        label: "Polish writing",
        detail: "Make your message clear",
        prompt: "Help me make this writing clearer, tighter, and more persuasive.",
    },
    StarterPrompt {
        id: "explain-concept",
        label: "Break down a topic",
        detail: "Get a step-by-step explanation",
        prompt: "Break down this topic clearly with key trade-offs and concrete examples.",
    },
];

const COMPARE_FILES: StarterPrompt = StarterPrompt {
    id: "compare-files",
    label: "Compare these",
    detail: "Compare the key trade-offs",
    prompt: "Compare these two workspace files in a concise side-by-side handoff. Link each source file, highlight the important differences, and call out any decision still open.",
};
const EXTRACT_DECISIONS: StarterPrompt = StarterPrompt {
    id: "extract-decisions",
    label: "Pull out decisions",
    detail: "Find decisions and owners",
    prompt: "Pull out the decisions recorded in these meeting notes. Separate confirmed decisions from open questions, and name owners where stated.",
};
const SUMMARIZE_FILES: StarterPrompt = StarterPrompt {
    id: "summarize-files",
    label: "Summarize the selection",
    detail: "Turn the main points into a brief",
    prompt: "Write a concise brief of the main points in the selected workspace files.",
};

fn looks_like_meeting_notes(path: &str) -> bool {
    let path = std::path::Path::new(path);
    let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    name.split(|c: char| !c.is_alphanumeric()).any(|word| {
        [
            "meeting",
            "meetingnotes",
            "meetingminutes",
            "minutes",
            "standup",
            "sync",
            "transcript",
            "retro",
        ]
        .iter()
        .any(|marker| word.eq_ignore_ascii_case(marker))
    }) && path.extension().and_then(|s| s.to_str()).is_none_or(|ext| {
        [
            "txt", "md", "markdown", "doc", "docx", "odt", "rtf", "pdf", "vtt", "srt",
        ]
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Suggestions only use explicit selections and already-cached root names, never a scan.
pub(crate) fn landing_starter_prompts(
    files: &[String],
    root: &[crate::state::WorkspaceFileEntry],
) -> impl Iterator<Item = &'static StarterPrompt> {
    let defaults: &[StarterPrompt] = if !files.is_empty() {
        &[]
    } else if root.iter().any(|e| {
        !e.is_dir
            && matches!(
                e.name.as_str(),
                "Cargo.toml" | "package.json" | "go.mod" | "pyproject.toml" | "CMakeLists.txt"
            )
    }) {
        &WORKSPACE_STARTER_PROMPTS
    } else {
        &QUICK_STARTER_PROMPTS
    };
    [
        (files.len() == 2).then_some(&COMPARE_FILES),
        files
            .iter()
            .any(|p| looks_like_meeting_notes(p))
            .then_some(&EXTRACT_DECISIONS),
        (!files.is_empty()).then_some(&SUMMARIZE_FILES),
    ]
    .into_iter()
    .flatten()
    .chain(defaults)
}

impl StarterPrompt {
    pub(super) fn draft_text(&self, files: &[String]) -> String {
        use std::fmt::Write;
        let mut draft = self.prompt.to_owned();
        if !files.is_empty() {
            draft.push_str("\n\nWorkspace files:");
            for path in files {
                if self.id != EXTRACT_DECISIONS.id || looks_like_meeting_notes(path) {
                    // Quote delimiters, line breaks and other special characters in filenames.
                    write!(draft, "\n- {path:?}").expect("writing to a String");
                }
            }
        }
        draft
    }
}

/// Human-readable display label for a reasoning effort level.
pub fn reasoning_effort_label(effort: ReasoningEffortValue) -> &'static str {
    match effort {
        ReasoningEffortValue::None => "Off",
        ReasoningEffortValue::Minimal => "Minimal",
        ReasoningEffortValue::Light => "Light",
        ReasoningEffortValue::Low => "Low",
        ReasoningEffortValue::Medium => "Medium",
        ReasoningEffortValue::High => "High",
        ReasoningEffortValue::Xhigh => "XHigh",
        ReasoningEffortValue::Max => "Max",
        ReasoningEffortValue::Dynamic => "Dynamic",
    }
}

/// Parses a persisted/thread reasoning effort string back into `ReasoningEffortValue`.
pub fn parse_reasoning_effort(raw: Option<&str>) -> Option<ReasoningEffortValue> {
    ReasoningEffortValue::parse(raw?)
}

/// Older Codex transcripts contain a successful Code Mode wrapper immediately
/// after the native command, even when the command was denied. Only fold a
/// literal match; keep independent runs, errors and ambiguous scripts visible.
fn repeats_native_command(previous: &FeedItem, code: &str) -> bool {
    let FeedItem::Tool {
        tool_name, input, ..
    } = previous
    else {
        return false;
    };
    if tool_name != "commandExecution" {
        return false;
    }
    let Some(cmd) = command_line(input) else {
        return false;
    };
    code.contains(&format!("'{cmd}'"))
        || code.contains(&format!("`{cmd}`"))
        || serde_json::to_string(&cmd).is_ok_and(|quoted| code.contains(&quoted))
}

/// Synthetic step ID for one statically parsed call inside a legacy/streaming `codeMode` item.
/// Single-call scripts reuse `parent_id` so existing disclosure and diff keys stay unchanged.
pub(super) fn code_mode_step_id(parent_id: &str, index: usize, total: usize) -> String {
    if total == 1 {
        parent_id.to_owned()
    } else {
        format!("{parent_id}:step:{index}")
    }
}

/// Splits a multi-call synthetic `codeMode` step ID (`<parent>:step:<index>`).
pub(super) fn parse_code_mode_step_id(step_id: &str) -> Option<(&str, usize)> {
    let (parent, idx) = step_id.rsplit_once(":step:")?;
    (!parent.is_empty()).then_some((parent, idx.parse().ok()?))
}

/// Returns `true` when `feed[index + 1..]` (before the next user message) contains at least one
/// runtime-emitted nested tool item belonging to the `codeMode` item `id`.
pub(super) fn has_runtime_code_mode_children(feed: &[FeedItem], index: usize, id: &str) -> bool {
    for item in &feed[index.saturating_add(1)..] {
        if is_user_message(item) {
            break;
        }
        if let FeedItem::Tool { id: child_id, .. } = item
            && code_mode_parent_item_id(child_id) == Some(id)
        {
            return true;
        }
    }
    false
}

/// Statically parsed `tools.*(...)` calls for a `codeMode` item that has no runtime-emitted child
/// tool items (historical transcripts or scripts still streaming their arguments).
pub(super) fn legacy_code_mode_calls(
    tool_name: &str,
    input: &Value,
    has_runtime_children: bool,
    developer_mode: bool,
) -> Vec<ParsedCodeModeCall> {
    if developer_mode || has_runtime_children || !is_code_mode_tool_name(tool_name) {
        return Vec::new();
    }
    command_script(input)
        .map(extract_code_mode_calls)
        .unwrap_or_default()
}

/// Compact label summarizing distinct tool names parsed from a failed multi-call legacy script.
pub(super) fn format_parsed_code_mode_summary_name(calls: &[ParsedCodeModeCall]) -> String {
    let mut names = Vec::new();
    for call in calls {
        if !names
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&call.tool_name))
        {
            names.push(call.tool_name.clone());
        }
    }
    match names.as_slice() {
        [] => "Code Mode".to_string(),
        [one] => humanize_tool_name(one),
        [first, second] => format!(
            "{} + {}",
            humanize_tool_name(first),
            humanize_tool_name(second)
        ),
        [first, rest @ ..] => format!("{} + {} more", humanize_tool_name(first), rest.len()),
    }
}

fn is_code_mode_wait_hidden(
    feed: &[FeedItem],
    index: usize,
    input: &Value,
    output: Option<&Value>,
    status: ToolRunStatus,
) -> bool {
    if matches!(status, ToolRunStatus::Failed | ToolRunStatus::Declined) {
        return false;
    }
    if input.get("terminate") == Some(&Value::Bool(true)) {
        return false;
    }
    let out_status = output.and_then(|o| o.get("status")).and_then(Value::as_str);
    if out_status == Some("cancelled") {
        return false;
    }
    if status == ToolRunStatus::Completed && out_status == Some("running") {
        return true;
    }
    let Some(cell_id) = json_str(input, &["cellId", "cell_id"]) else {
        return false;
    };
    for (cm_index, item) in feed[..index].iter().enumerate().rev() {
        if is_user_message(item) {
            break;
        }
        if let FeedItem::Tool {
            id: cm_id,
            tool_name,
            output: cm_output,
            ..
        } = item
            && is_code_mode_tool_name(tool_name)
            && cm_output
                .as_ref()
                .and_then(|o| json_str(o, &["cellId", "cell_id"]))
                == Some(cell_id)
        {
            return has_runtime_code_mode_children(feed, cm_index, cm_id);
        }
    }
    false
}

/// Newest first, so checking the displayed page need not walk earlier history.
pub(super) fn displayable_indices(
    feed: &[FeedItem],
    developer_mode: bool,
) -> impl Iterator<Item = usize> + Clone {
    // Children always appear after their parent `codeMode` item, so walking newest-first sees
    // every emitted child before reaching its parent without an upfront scan of the full feed.
    let mut code_mode_parents_with_children: HashSet<&str> = HashSet::new();
    feed.iter()
        .enumerate()
        .rev()
        .filter_map(move |(index, item)| {
            if let FeedItem::Tool { id, .. } = item
                && let Some(parent_id) = code_mode_parent_item_id(id)
            {
                code_mode_parents_with_children.insert(parent_id);
            }
            let visible = match item {
                FeedItem::Todos { .. } => false,
                FeedItem::Log { .. } | FeedItem::System { .. } => developer_mode,
                FeedItem::Tool {
                    id,
                    tool_name,
                    status,
                    ..
                } if !developer_mode && is_code_mode_tool_name(tool_name) => {
                    matches!(status, ToolRunStatus::Failed | ToolRunStatus::Declined)
                        || !code_mode_parents_with_children.contains(id.as_str())
                }
                FeedItem::Tool {
                    tool_name,
                    input,
                    output,
                    status,
                    ..
                } if !developer_mode && is_code_mode_wait_tool_name(tool_name) => {
                    !is_code_mode_wait_hidden(feed, index, input, output.as_ref(), *status)
                }
                FeedItem::Tool {
                    tool_name,
                    input,
                    status: ToolRunStatus::Completed,
                    ..
                } if !developer_mode
                    && index > 0
                    && matches!(tool_name.as_str(), "exec_command" | "shell_command")
                    && json_val(input, &["command", "cmd", "script"]).is_none() =>
                {
                    !command_script(input)
                        .is_some_and(|code| repeats_native_command(&feed[index - 1], code))
                }
                FeedItem::Message {
                    role: FeedMessageRole::User,
                    content,
                    ..
                } => content.trim() != HIDDEN_RETRY_TURN_PROMPT,
                _ => true,
            };
            visible.then_some(index)
        })
}

/// Filtered items never consume a slot or contribute to the pager or unseen count.
pub(super) fn select_feed_window(
    feed: &[FeedItem],
    developer_mode: bool,
    visible_count: usize,
) -> (Vec<usize>, usize) {
    let mut items = displayable_indices(feed, developer_mode);
    let mut visible: Vec<_> = items.by_ref().take(visible_count.max(1)).collect();
    visible.reverse();
    (visible, items.count())
}

pub(super) enum ChatRenderItem {
    Row(usize),
    ActivityGroup(ActivityGroup),
    /// The "Worked for 1m 14s" line that folds a turn's steps and interim notes.
    WorkHeader(TurnWork),
    /// The hairline between a finished turn's folded work and its final answer.
    WorkDivider(String),
}

/// A turn's work: everything between the user's message and the final answer.
/// A live turn's work stays open by default; a finished turn's folds away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TurnWork {
    pub id: String,
    pub started_at_ms: i64,
    /// When the final answer began. `None` while the turn is live.
    pub ended_at_ms: Option<i64>,
}

impl TurnWork {
    pub fn is_live(&self) -> bool {
        self.ended_at_ms.is_none()
    }

    pub fn default_open(&self) -> bool {
        self.is_live()
    }

    /// "Worked for 1m 14s", or "Working for 12s" while live (just "Working" under a second).
    pub fn label(&self, now_ms: i64) -> String {
        let end = self.ended_at_ms.unwrap_or(now_ms);
        let elapsed = if self.started_at_ms > 0 {
            (end - self.started_at_ms).max(0)
        } else {
            0
        };
        match (self.is_live(), elapsed >= 1000) {
            (true, true) => format!("Working for {}", format_duration_compact(elapsed)),
            (true, false) => "Working".to_string(),
            (false, true) => format!("Worked for {}", format_duration_compact(elapsed)),
            (false, false) => "Worked for less than a second".to_string(),
        }
    }
}

fn is_user_message(item: &FeedItem) -> bool {
    matches!(
        item,
        FeedItem::Message {
            role: FeedMessageRole::User,
            ..
        }
    )
}

/// Folds each turn's steps and interim notes under one "Worked for" line.
///
/// A finished turn whose final answer follows its last step becomes
/// `[header, (work…), divider, answer…]`, with the work present only while the header is open.
/// The live trailing turn keeps its rows in place under a "Working for" header. Turns without
/// steps, and finished turns that never reached an answer, render unchanged so a failure and
/// its Retry stay in view.
pub(super) fn fold_turn_work(
    feed: &[FeedItem],
    items: Vec<ChatRenderItem>,
    thread_busy: bool,
    is_open: impl Fn(&str, bool) -> bool,
) -> Vec<ChatRenderItem> {
    let mut out = Vec::with_capacity(items.len() + 4);
    let mut turn: Vec<ChatRenderItem> = Vec::new();
    // The user message that opened the current turn, if it is on this page.
    let mut opener: Option<usize> = None;
    let mut iter = items.into_iter().peekable();
    loop {
        let next = iter.next();
        let boundary = match &next {
            None => true,
            Some(ChatRenderItem::Row(i)) => is_user_message(&feed[*i]),
            Some(_) => false,
        };
        if !boundary {
            turn.extend(next);
            continue;
        }
        let trailing = next.is_none();
        let live = trailing && thread_busy;
        fold_one_turn(
            feed,
            opener,
            std::mem::take(&mut turn),
            live,
            &is_open,
            &mut out,
        );
        match next {
            Some(item @ ChatRenderItem::Row(i)) => {
                opener = Some(i);
                out.push(item);
            }
            _ => break,
        }
    }
    out
}

fn fold_one_turn(
    feed: &[FeedItem],
    opener: Option<usize>,
    turn: Vec<ChatRenderItem>,
    live: bool,
    is_open: &impl Fn(&str, bool) -> bool,
    out: &mut Vec<ChatRenderItem>,
) {
    let last_step = turn
        .iter()
        .rposition(|item| matches!(item, ChatRenderItem::ActivityGroup(_)));
    let Some(last_step) = last_step else {
        out.extend(turn);
        return;
    };
    let first_index = |item: &ChatRenderItem| match item {
        ChatRenderItem::Row(i) => Some(*i),
        ChatRenderItem::ActivityGroup(g) => g.indices.first().copied(),
        _ => None,
    };
    // A turn cut by the pager still dates from the user message before it.
    let opener = opener.or_else(|| {
        let first = turn.iter().find_map(first_index)?;
        feed[..first].iter().rposition(is_user_message)
    });
    let id_source = opener
        .or_else(|| turn.iter().find_map(first_index))
        .map(|i| item_id(&feed[i]).to_string())
        .unwrap_or_default();
    let started_at_ms = opener
        .or_else(|| turn.iter().find_map(first_index))
        .map_or(0, |i| item_timestamp_ms(&feed[i]));
    let id = format!("work-{id_source}");

    if live {
        let work = TurnWork {
            id,
            started_at_ms,
            ended_at_ms: None,
        };
        let open = is_open(&work.id, work.default_open());
        out.push(ChatRenderItem::WorkHeader(work));
        if open {
            out.extend(turn);
        } else {
            out.extend(turn.into_iter().filter(|item| {
                matches!(item, ChatRenderItem::Row(i) if html_render_ref(&feed[*i]).is_some())
            }));
        }
        return;
    }

    let answer = turn.iter().rposition(|item| {
        matches!(item, ChatRenderItem::Row(i) if matches!(
            feed[*i],
            FeedItem::Message { role: FeedMessageRole::Assistant, .. }
        ))
    });
    let Some(answer) = answer.filter(|&a| a > last_step) else {
        out.extend(turn);
        return;
    };
    let ChatRenderItem::Row(answer_index) = turn[answer] else {
        unreachable!("the answer position was matched as a row");
    };
    let work = TurnWork {
        id,
        started_at_ms,
        ended_at_ms: Some(item_timestamp_ms(&feed[answer_index])),
    };
    let open = is_open(&work.id, work.default_open());
    let divider = ChatRenderItem::WorkDivider(work.id.clone());
    out.push(ChatRenderItem::WorkHeader(work));
    let mut turn = turn;
    let tail = turn.split_off(answer);
    let mut visible_renders = Vec::new();
    let mut folded = Vec::with_capacity(turn.len());
    for item in turn {
        if matches!(item, ChatRenderItem::Row(i) if html_render_ref(&feed[i]).is_some()) {
            visible_renders.push(item);
        } else {
            folded.push(item);
        }
    }
    if open {
        out.extend(folded);
    }
    out.push(divider);
    out.extend(visible_renders);
    out.extend(tail);
}

/// A nonempty run of reasoning and tool steps in display order. Indices need not be
/// contiguous in the source transcript: hidden messages can fall between two steps.
pub(super) struct ActivityGroup {
    pub id: String,
    pub indices: Vec<usize>,
    pub is_live: bool,
    pub is_retryable: bool,
    pub default_open: bool,
}

impl ActivityGroup {
    pub fn items<'a>(
        &'a self,
        feed: &'a [FeedItem],
    ) -> impl DoubleEndedIterator<Item = &'a FeedItem> {
        self.indices.iter().map(|&i| &feed[i])
    }

    /// The latest pending/running tool step in this group, if any.
    pub fn active_tool<'a>(&self, feed: &'a [FeedItem]) -> Option<&'a FeedItem> {
        self.indices.iter().rev().map(|&i| &feed[i]).find(|item| {
            matches!(
                item,
                FeedItem::Tool {
                    status: ToolRunStatus::Pending | ToolRunStatus::Running,
                    ..
                }
            )
        })
    }

    #[cfg(test)]
    pub fn current_action(&self, feed: &[FeedItem]) -> String {
        self.current_action_for_mode(feed, false)
    }

    pub(super) fn current_action_for_mode(
        &self,
        feed: &[FeedItem],
        developer_mode: bool,
    ) -> String {
        let active = self.indices.iter().rev().copied().find(|&i| {
            matches!(
                feed[i],
                FeedItem::Tool {
                    status: ToolRunStatus::Pending | ToolRunStatus::Running,
                    ..
                }
            )
        });
        match active.map(|i| (i, &feed[i])) {
            Some((
                index,
                FeedItem::Tool {
                    id,
                    tool_name,
                    input,
                    ..
                },
            )) => {
                let has_children = has_runtime_code_mode_children(feed, index, id);
                let parsed = legacy_code_mode_calls(tool_name, input, has_children, developer_mode);
                if let Some(last) = parsed.last() {
                    live_phrase(step_kind(&last.tool_name), &last.tool_name)
                } else {
                    live_phrase(step_kind(tool_name), tool_name)
                }
            }
            _ => "Thinking".to_string(),
        }
    }

    #[cfg(test)]
    pub fn summary_label(&self, feed: &[FeedItem]) -> String {
        self.summary_label_for_mode(feed, false)
    }

    pub(super) fn summary_label_for_mode(&self, feed: &[FeedItem], developer_mode: bool) -> String {
        let mut steps = Vec::new();
        for &index in &self.indices {
            let FeedItem::Tool {
                id,
                tool_name,
                input,
                status,
                ..
            } = &feed[index]
            else {
                continue;
            };
            let has_children = has_runtime_code_mode_children(feed, index, id);
            let parsed = legacy_code_mode_calls(tool_name, input, has_children, developer_mode);
            if parsed.is_empty() {
                let kind = step_kind(tool_name);
                steps.push(StepFact {
                    kind,
                    status: *status,
                    name: step_name(kind, tool_name, input),
                });
            } else if parsed.len() > 1
                && matches!(status, ToolRunStatus::Failed | ToolRunStatus::Declined)
            {
                steps.push(StepFact {
                    kind: StepKind::Other,
                    status: *status,
                    name: Some(format_parsed_code_mode_summary_name(&parsed)),
                });
            } else {
                for call in parsed {
                    let kind = step_kind(&call.tool_name);
                    steps.push(StepFact {
                        kind,
                        status: *status,
                        name: step_name(kind, &call.tool_name, &call.input),
                    });
                }
            }
        }
        if steps.is_empty() {
            "Thought".to_string()
        } else {
            summary_sentence(&steps)
        }
    }
}

pub(super) fn item_timestamp_ms(item: &FeedItem) -> i64 {
    match item {
        FeedItem::Message { timestamp_ms, .. }
        | FeedItem::Reasoning { timestamp_ms, .. }
        | FeedItem::Tool { timestamp_ms, .. }
        | FeedItem::Todos { timestamp_ms, .. }
        | FeedItem::Log { timestamp_ms, .. }
        | FeedItem::Error { timestamp_ms, .. }
        | FeedItem::System { timestamp_ms, .. } => *timestamp_ms,
    }
}

pub(super) fn item_is_streaming(item: &FeedItem) -> bool {
    match item {
        FeedItem::Message { streaming, .. } | FeedItem::Reasoning { streaming, .. } => *streaming,
        FeedItem::Tool {
            status, streaming, ..
        } => *streaming || matches!(status, ToolRunStatus::Pending | ToolRunStatus::Running),
        _ => false,
    }
}

/// Extracts a validated inline HTML render reference from a completed `html_render` tool item.
pub(super) fn html_render_ref(
    item: &FeedItem,
) -> Option<cowork_protocol::html_render::HtmlRenderRef> {
    let FeedItem::Tool {
        tool_name,
        status: ToolRunStatus::Completed,
        output,
        ..
    } = item
    else {
        return None;
    };
    cowork_protocol::html_render::extract_html_render_ref(tool_name, output.as_ref())
}

fn is_activity(item: &FeedItem) -> bool {
    match item {
        FeedItem::Reasoning { .. } => true,
        FeedItem::Tool { .. } => html_render_ref(item).is_none(),
        _ => false,
    }
}

fn chat_runs<'a>(
    feed: &'a [FeedItem],
    visible: &'a [usize],
) -> impl DoubleEndedIterator<Item = &'a [usize]> {
    visible.chunk_by(|&a, &b| is_activity(&feed[a]) && is_activity(&feed[b]))
}

fn activity_disclosure(feed: &[FeedItem], indices: &[usize]) -> (String, bool) {
    let id = format!(
        "activity-{}",
        code_mode_root_item_id(item_id(&feed[indices[0]]))
    );
    let failed = indices.iter().any(|&i| {
        matches!(
            feed[i],
            FeedItem::Tool {
                status: ToolRunStatus::Failed | ToolRunStatus::Declined,
                ..
            }
        )
    });
    (id, failed)
}

pub(super) fn awaiting_tool_approval(pending: &[ChatInteraction], id: &str) -> bool {
    pending.iter().any(|p| match p {
        ChatInteraction::CommandApproval { item_id, .. }
        | ChatInteraction::FileChangeApproval { item_id, .. } => item_id == id,
        ChatInteraction::UserInput { .. } => false,
    })
}

/// A cached diff only needs live input when both the tool and its displayed group are open.
/// Pending approvals already bypass the surface cache before this check.
pub(super) fn has_visible_diff(
    ui: &super::state::ChatUiState,
    feed: &[FeedItem],
    developer_mode: bool,
    visible_count: usize,
) -> bool {
    if ui.tool_diff_states.is_empty() {
        return false;
    }
    let page = displayable_indices(feed, developer_mode).take(visible_count.max(1));
    let open = |i: usize| ui.has_open_diff(&feed[i], &[]);
    if !page.clone().any(open) {
        return false;
    }
    let mut visible: Vec<_> = page.collect();
    visible.reverse();
    chat_runs(feed, &visible).rev().any(|indices| {
        if !indices.iter().copied().any(open) {
            return false;
        }
        let (id, default_open) = activity_disclosure(feed, indices);
        ui.is_activity_expanded(&id, default_open)
    })
}

/// Group adjacent displayed steps without formatting summaries for offscreen rows.
/// Interim assistant messages stay separate, and only the trailing group owns a live turn.
pub(super) fn build_chat_render_items(
    feed: &[FeedItem],
    visible: &[usize],
    thread_busy: bool,
) -> Vec<ChatRenderItem> {
    chat_runs(feed, visible)
        .map(|indices| {
            let first = indices[0];
            if !is_activity(&feed[first]) {
                return ChatRenderItem::Row(first);
            }
            let trailing = indices.last() == visible.last();
            let (id, failed) = activity_disclosure(feed, indices);
            ChatRenderItem::ActivityGroup(ActivityGroup {
                id,
                indices: indices.to_vec(),
                is_live: trailing && thread_busy,
                is_retryable: trailing && !thread_busy && failed,
                default_open: failed,
            })
        })
        .collect()
}

/// A live activity group or a streaming assistant row already signals work.
pub(super) fn should_show_working_placeholder(
    feed: &[FeedItem],
    visible: &[usize],
    thread_busy: bool,
) -> bool {
    thread_busy
        && !matches!(
            visible.last().map(|&i| &feed[i]),
            Some(
                FeedItem::Reasoning { .. }
                    | FeedItem::Tool { .. }
                    | FeedItem::Message {
                        role: FeedMessageRole::Assistant,
                        streaming: true,
                        ..
                    }
            )
        )
}

/// Formats millisecond durations into concise human labels (`2s`, `1m 14s`, `420ms`).
pub fn format_duration_compact(ms: i64) -> String {
    let clamped = ms.max(0);
    if clamped < 1000 {
        return format!("{clamped}ms");
    }
    let total_secs = clamped / 1000;
    if total_secs < 60 {
        return format!("{total_secs}s");
    }
    let mins = total_secs / 60;
    let rem_secs = total_secs % 60;
    if mins < 60 {
        if rem_secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem_secs}s")
        }
    } else {
        let hours = mins / 60;
        let rem_mins = mins % 60;
        if rem_mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rem_mins}m")
        }
    }
}

/// Formatted tool row card content (`toolCardFormatting.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCardFormatted {
    pub title: String,
    /// Full source text; the view applies width-aware elision.
    pub subtitle: String,
    pub details: Vec<(String, String)>,
}

/// Middle-truncates a path for a detail view with a fixed character budget.
/// Tool subtitles should instead retain the full path and use Rune's layout-aware elision.
pub fn middle_truncate_path(path: &str, max_chars: usize) -> String {
    let count = path.chars().count();
    if count <= max_chars || max_chars < 6 {
        return path.to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 2;
    let tail = keep - head;
    let prefix: String = path.chars().take(head).collect();
    let suffix: String = path.chars().skip(count - tail).collect();
    format!("{prefix}…{suffix}")
}

/// End-truncates text safely on char boundaries for previews with a fixed character budget.
/// Width-constrained view text should instead use Rune's layout-aware elision.
pub fn truncate_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars < 2 {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

/// Converts a raw tool name to human-readable title (`src/shared/toolCardFormatting.ts`).
pub fn humanize_tool_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "nativewebsearch" | "websearch" | "web_search" => return "Web Search".to_string(),
        "nativeurlcontext" => return "URL Context".to_string(),
        "nativefilesearch" => return "File Search".to_string(),
        "nativegooglemaps" => return "Google Maps".to_string(),
        "nativemcpservertool" => return "MCP Tool".to_string(),
        "webfetch" | "web_fetch" => return "Web Fetch".to_string(),
        "bash" | "commandexecution" | "command_execution" => return "Run command".to_string(),
        "read" | "read_file" | "readfile" => return "Read file".to_string(),
        "write" | "write_file" | "writefile" => return "Write file".to_string(),
        "edit" | "edit_file" | "editfile" => return "Edit file".to_string(),
        // Repo contract: standard-chat todoWrite is a plan checklist, never durable Task mode.
        "todowrite" | "todo_write" => return "Plan checklist".to_string(),
        "spawnagent" | "spawn_agent" => return "Subagent".to_string(),
        "waitforagent" | "wait_for_agent" => return "Wait for subagent".to_string(),
        _ if cowork_protocol::html_render::is_html_render_tool_name(name) => {
            return "Render HTML".to_string();
        }
        _ if cowork_protocol::html_render::is_html_preview_tool_name(name) => {
            return "Preview HTML".to_string();
        }
        _ => {}
    }
    let compact = name
        .strip_prefix("tool:")
        .or_else(|| name.strip_prefix("tool."))
        .or_else(|| name.strip_prefix("tool_"))
        .unwrap_or(name);
    let mut out = String::with_capacity(compact.len() + 4);
    let mut prev_lower = false;
    for ch in compact.chars() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            prev_lower = false;
        } else if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
            out.push(ch);
            prev_lower = false;
        } else {
            out.push(ch);
            prev_lower = ch.is_ascii_lowercase();
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return "Tool".to_string();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Tool".to_string(),
    }
}

fn json_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s.trim());
        }
    }
    None
}

fn json_val<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(v) = obj.get(*key) {
            return Some(v);
        }
    }
    None
}

fn native_search_queries(input: &Value) -> Vec<String> {
    input
        .get("queries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn compact_query_list(values: &[String], max_items: usize) -> String {
    let mut shown: Vec<String> = values
        .iter()
        .take(max_items)
        .map(|q| truncate_text(q, 80))
        .collect();
    if values.len() > max_items {
        shown.push(format!("+{} more", values.len() - max_items));
    }
    shown.join("; ")
}

fn value_as_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        _ => v.to_string(),
    }
}

/// What a tool call acts on, in full (a command, path, query or target), or empty when its
/// input names nothing. The view elides it for the available width.
pub(super) fn tool_subject(tool_name: &str, input: &Value) -> String {
    let lower = tool_name.to_ascii_lowercase();
    match lower.as_str() {
        "bash" | "commandexecution" | "command_execution" => {
            let cmd = json_str(input, &["command", "cmd", "script"]).unwrap_or("");
            let desc = json_str(input, &["description"]);
            desc.map(str::to_string).unwrap_or_else(|| cmd.to_string())
        }
        "read" | "read_file" | "readfile" | "write" | "write_file" | "writefile" | "edit"
        | "edit_file" | "editfile" => {
            let path = json_str(input, &["file_path", "path", "filePath"]).unwrap_or("");
            path.to_string()
        }
        "nativefilesearch" => "Searching files".to_string(),
        "nativegooglemaps" => {
            let queries = native_search_queries(input);
            if queries.is_empty() {
                "Searching Google Maps".to_string()
            } else {
                format!("Searching Maps: {}", compact_query_list(&queries, 2))
            }
        }
        "nativemcpservertool" => {
            let tool = json_str(input, &["name", "toolName"]).unwrap_or("tool");
            let server = json_str(input, &["server_name", "serverName"]).unwrap_or("MCP server");
            format!("{tool} on {server}")
        }
        "websearch" | "web_search" | "nativewebsearch" => {
            let queries = native_search_queries(input);
            if !queries.is_empty() {
                format!("Searching for: {}", compact_query_list(&queries, 2))
            } else {
                let query = json_str(input, &["query", "q"]).unwrap_or("");
                if !query.is_empty() {
                    format!("Searching for: {query}")
                } else {
                    "Searching the web".to_string()
                }
            }
        }
        "webfetch" | "web_fetch" => {
            let url = json_str(input, &["url"]).unwrap_or("");
            if !url.is_empty() {
                format!("Fetching: {url}")
            } else {
                String::new()
            }
        }
        "grep" | "glob" | "find" => {
            let pattern = json_str(input, &["pattern", "query"]).unwrap_or("");
            pattern.to_string()
        }
        "todowrite" | "todo_write" => {
            let count = json_val(input, &["todos", "items"])
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if count > 0 {
                format!(
                    "{count} checklist item{}",
                    if count == 1 { "" } else { "s" }
                )
            } else {
                "Updated checklist".to_string()
            }
        }
        "spawnagent" | "spawn_agent" => {
            let target = json_str(input, &["nickname", "title", "role", "agent"])
                .or_else(|| json_str(input, &["task", "prompt"]));
            target.map(str::to_string).unwrap_or_default()
        }
        "waitforagent" | "wait_for_agent" => json_str(input, &["agentId", "id", "target"])
            .map(str::to_string)
            .unwrap_or_default(),
        _ if cowork_protocol::html_render::is_html_render_tool_name(tool_name)
            || cowork_protocol::html_render::is_html_preview_tool_name(tool_name) =>
        {
            json_str(input, &["title", "path"])
                .map(str::to_string)
                .unwrap_or_default()
        }
        _ => json_str(
            input,
            &["path", "file_path", "url", "query", "command", "question"],
        )
        .map(str::to_string)
        .unwrap_or_default(),
    }
}

// ── Trace wording ────────────────────────────────────────────────────────────────────────────
// The verbs, objects and summary sentence of the activity trace ("Read 8 files, ran a command,
// updating plan, 1 failed"), and the line counts behind its `+N −N` diffstat.

/// What a tool step does: picks its trace verb and its clause in a group's summary sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepKind {
    /// Reads a file ("Read spec.md").
    Read,
    /// Edits or patches an existing file ("Edited theme.rs").
    Edit,
    /// Writes a new file ("Created toggles.rs").
    Create,
    /// Runs a shell command ("Ran ls -R /tmp").
    Command,
    /// Searches the workspace (grep, glob, file search).
    Search,
    /// Searches the web.
    WebSearch,
    /// Fetches a page.
    Fetch,
    /// Updates the plan checklist.
    Plan,
    /// Starts a subagent.
    Subagent,
    /// Waits for a subagent.
    WaitAgent,
    /// Any other tool, named by its humanized tool name.
    Other,
}

/// Classifies a tool by name for its trace wording.
pub fn step_kind(tool_name: &str) -> StepKind {
    let lower = tool_name.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);
    match lower.as_str() {
        "read" | "read_file" | "readfile" | "view" | "view_file" => StepKind::Read,
        "edit" | "edit_file" | "editfile" | "multiedit" | "multi_edit" | "str_replace"
        | "str_replace_editor" | "apply_patch" | "applypatch" | "filechange" | "file_change" => {
            StepKind::Edit
        }
        "write" | "write_file" | "writefile" | "create" | "create_file" | "createfile" => {
            StepKind::Create
        }
        "bash" | "commandexecution" | "command_execution" | "shell" | "exec" | "exec_command"
        | "run_command" => StepKind::Command,
        "websearch" | "web_search" | "nativewebsearch" => StepKind::WebSearch,
        "webfetch" | "web_fetch" | "fetch" | "nativeurlcontext" => StepKind::Fetch,
        "grep" | "glob" | "find" | "nativefilesearch" => StepKind::Search,
        "todowrite" | "todo_write" | "update_plan" | "updateplan" => StepKind::Plan,
        "spawnagent" | "spawn_agent" => StepKind::Subagent,
        "waitforagent" | "wait_for_agent" => StepKind::WaitAgent,
        "toolsearch" | "tool_search" | "codemode" | "code_mode" | "html_render"
        | "html_preview" => StepKind::Other,
        _ if cowork_protocol::html_render::is_html_render_tool_name(tool_name)
            || cowork_protocol::html_render::is_html_preview_tool_name(tool_name) =>
        {
            StepKind::Other
        }
        _ if lower.starts_with("native") || has("mcp") => StepKind::Other,
        _ if has("todo") || has("plan") => StepKind::Plan,
        _ if has("agent") && has("wait") => StepKind::WaitAgent,
        _ if has("agent") => StepKind::Subagent,
        _ if has("bash") || has("shell") || has("command") => StepKind::Command,
        _ if has("websearch") || has("web_search") => StepKind::WebSearch,
        _ if has("grep") || has("glob") || has("search") => StepKind::Search,
        _ if has("patch") || has("edit") => StepKind::Edit,
        _ if has("write") || has("create") => StepKind::Create,
        _ if has("read") => StepKind::Read,
        _ => StepKind::Other,
    }
}

/// The muted verb of a step row: past tense once the step completed ("Read", "Ran"), the present
/// participle while it runs or after it failed ("Reading", "Updating plan").
pub fn step_verb(kind: StepKind, tool_name: &str, status: ToolRunStatus) -> Cow<'static, str> {
    let done = status == ToolRunStatus::Completed;
    let pick = |past: &'static str, present: &'static str| {
        Cow::Borrowed(if done { past } else { present })
    };
    match kind {
        StepKind::Read => pick("Read", "Reading"),
        StepKind::Edit => pick("Edited", "Editing"),
        StepKind::Create => pick("Created", "Creating"),
        StepKind::Command => Cow::Borrowed(match status {
            ToolRunStatus::Declined => "Attempted",
            ToolRunStatus::Completed | ToolRunStatus::Failed => "Ran",
            ToolRunStatus::Pending | ToolRunStatus::Running => "Running",
        }),
        StepKind::Search => pick("Searched", "Searching"),
        StepKind::WebSearch => pick("Searched the web", "Searching the web"),
        StepKind::Fetch => pick("Fetched", "Fetching"),
        StepKind::Plan => pick("Updated plan", "Updating plan"),
        StepKind::Subagent => pick("Ran subagent", "Running subagent"),
        StepKind::WaitAgent => pick("Waited for subagent", "Waiting for subagent"),
        StepKind::Other => Cow::Owned(humanize_tool_name(tool_name)),
    }
}

/// The base-ink object after a step's verb: a file's name, a command's first line, a query,
/// a subagent's title. Empty when the step names nothing ("Updating plan").
pub fn step_object(kind: StepKind, tool_name: &str, input: &Value) -> String {
    match kind {
        StepKind::Read | StepKind::Edit | StepKind::Create => tool_file_path(input)
            .map(|p| path_basename(p).to_string())
            .unwrap_or_default(),
        // Let Rune elide the first line to the available width, not just the program name.
        StepKind::Command => json_str(input, &["description"])
            .map(|desc| first_line(desc).to_string())
            .or_else(|| command_line(input).map(|line| first_line(&line).to_string()))
            .unwrap_or_else(|| {
                if command_script(input).is_some() {
                    "Code Mode script".into()
                } else {
                    "a command".into()
                }
            }),
        StepKind::WebSearch => {
            let queries = native_search_queries(input);
            if queries.is_empty() {
                json_str(input, &["query", "q"]).unwrap_or("").to_string()
            } else {
                compact_query_list(&queries, 2)
            }
        }
        StepKind::Fetch => json_str(input, &["url"])
            .map(str::to_string)
            .or_else(|| {
                let urls = input.get("urls").and_then(Value::as_array)?;
                let first = urls.first().and_then(Value::as_str)?;
                Some(if urls.len() > 1 {
                    format!("{first} +{} more", urls.len() - 1)
                } else {
                    first.to_string()
                })
            })
            .unwrap_or_default(),
        StepKind::Plan => String::new(),
        StepKind::Search | StepKind::Subagent | StepKind::WaitAgent | StepKind::Other => {
            first_line(&tool_subject(tool_name, input)).to_string()
        }
    }
}

/// The name a lone first clause may use instead of "a file" ("Edited theme.rs"): a file's
/// name for file steps, the tool's humanized name for other tools.
pub fn step_name(kind: StepKind, tool_name: &str, input: &Value) -> Option<String> {
    match kind {
        StepKind::Read | StepKind::Edit | StepKind::Create => tool_file_path(input)
            .map(path_basename)
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        StepKind::Other => Some(humanize_tool_name(tool_name)),
        _ => None,
    }
}

/// One tool step as the summary sentence sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepFact {
    pub kind: StepKind,
    pub status: ToolRunStatus,
    /// See [`step_name`].
    pub name: Option<String>,
}

/// The collapsed group's sentence: one clause per kind of step in order of first appearance,
/// counted and pluralized ("read 8 files", "ran a command"), the first clause capitalized and
/// naming its object when it covers a single step ("Edited theme.rs"), then "N failed".
/// Failed commands ran; denied commands never ran and get a separate count.
pub fn summary_sentence(steps: &[StepFact]) -> String {
    struct Tally<'s> {
        kind: StepKind,
        count: usize,
        done: bool,
        name: Option<&'s str>,
    }
    let mut tallies: Vec<Tally<'_>> = Vec::new();
    let mut failed = 0usize;
    let mut denied_commands = 0usize;
    for step in steps {
        if step.kind == StepKind::Command && step.status == ToolRunStatus::Declined {
            denied_commands += 1;
            continue;
        }
        if matches!(step.status, ToolRunStatus::Failed | ToolRunStatus::Declined) {
            failed += 1;
        }
        let done = step.status == ToolRunStatus::Completed
            || (step.kind == StepKind::Command && step.status == ToolRunStatus::Failed);
        match tallies.iter_mut().find(|t| t.kind == step.kind) {
            Some(t) => {
                t.count += 1;
                t.done |= done;
            }
            None => tallies.push(Tally {
                kind: step.kind,
                count: 1,
                done,
                name: step.name.as_deref(),
            }),
        }
    }
    let has_file_search = tallies.iter().any(|t| t.kind == StepKind::Search);
    let mut clauses: Vec<String> = tallies
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            summary_clause(
                t.kind,
                t.count,
                (idx == 0).then_some(t.name).flatten(),
                t.done,
                has_file_search,
            )
        })
        .collect();
    if failed > 0 {
        clauses.push(format!("{failed} failed"));
    }
    if denied_commands > 0 {
        let noun = if tallies.iter().any(|t| t.kind == StepKind::Command) {
            ""
        } else if denied_commands == 1 {
            " command"
        } else {
            " commands"
        };
        clauses.push(format!("{denied_commands}{noun} denied"));
    }
    capitalize_first(&clauses.join(", "))
}

fn summary_clause(
    kind: StepKind,
    n: usize,
    name: Option<&str>,
    past: bool,
    has_file_search: bool,
) -> String {
    let tense = |past_verb: &'static str, present_verb: &'static str| {
        if past { past_verb } else { present_verb }
    };
    let counted = |verb: &str, one: &str, many: &str| match (n, name) {
        (1, Some(name)) => format!("{verb} {name}"),
        (1, None) => format!("{verb} {one}"),
        _ => format!("{verb} {n} {many}"),
    };
    match kind {
        StepKind::Read => counted(tense("read", "reading"), "a file", "files"),
        StepKind::Edit => counted(tense("edited", "editing"), "a file", "files"),
        StepKind::Create => counted(tense("created", "creating"), "a file", "files"),
        StepKind::Command => counted(tense("ran", "running"), "a command", "commands"),
        StepKind::Search if n == 1 => tense("searched files", "searching files").into(),
        StepKind::Search => format!("{} {n} times", tense("searched files", "searching files")),
        StepKind::Fetch => counted(tense("fetched", "fetching"), "a page", "pages"),
        StepKind::Subagent => counted(tense("ran", "running"), "a subagent", "subagents"),
        StepKind::WaitAgent => counted(
            tense("waited for", "waiting for"),
            "a subagent",
            "subagents",
        ),
        StepKind::Other => counted(tense("used", "using"), "a tool", "tools"),
        StepKind::WebSearch => {
            let phrase = if has_file_search {
                tense("queried the web", "querying the web")
            } else {
                tense("searched the web", "searching the web")
            };
            if n == 1 {
                phrase.into()
            } else {
                format!("{phrase} {n} times")
            }
        }
        StepKind::Plan => tense("updated plan", "updating plan").into(),
    }
}

/// The live group's phrase while a step of `kind` runs ("Running subagent").
pub fn live_phrase(kind: StepKind, tool_name: &str) -> String {
    match kind {
        StepKind::Read => "Reading file".into(),
        StepKind::Edit => "Editing file".into(),
        StepKind::Create => "Creating file".into(),
        StepKind::Command => "Running command".into(),
        StepKind::Search => "Searching".into(),
        StepKind::WebSearch => "Searching the web".into(),
        StepKind::Fetch => "Fetching page".into(),
        StepKind::Plan => "Updating plan".into(),
        StepKind::Subagent => "Running subagent".into(),
        StepKind::WaitAgent => "Waiting for subagent".into(),
        StepKind::Other => format!("Running {}", humanize_tool_name(tool_name)),
    }
}

/// Lines a tool's change adds and removes, counted cheaply (no diffing): from its unified
/// patch, or from its old and new text with the shared leading and trailing lines dropped.
/// `None` when the tool changes no file text.
pub fn tool_line_stats(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    raw_diff: Option<&str>,
) -> Option<(usize, usize)> {
    let patch = raw_diff
        .filter(|p| !p.trim().is_empty())
        .or_else(|| output.and_then(|v| json_str(v, &["diff", "patch", "unifiedDiff"])))
        .or_else(|| json_str(input, &["patch", "diff"]));
    if let Some(patch) = patch {
        return Some(count_patch_lines(patch));
    }
    match step_kind(tool_name) {
        StepKind::Edit => {
            let pair = |v: &Value| {
                let old = v
                    .get("old_string")
                    .or_else(|| v.get("oldString"))?
                    .as_str()?;
                let new = v
                    .get("new_string")
                    .or_else(|| v.get("newString"))?
                    .as_str()?;
                Some(changed_line_counts(old, new))
            };
            if let Some(edits) = input.get("edits").and_then(Value::as_array) {
                let mut total = (0, 0);
                for (added, removed) in edits.iter().filter_map(pair) {
                    total.0 += added;
                    total.1 += removed;
                }
                return Some(total);
            }
            pair(input)
        }
        StepKind::Create => input
            .get("content")
            .and_then(Value::as_str)
            .map(|content| (content.lines().count(), 0)),
        _ => None,
    }
}

/// Sums [`tool_line_stats`] over a group's tools: the `+N −N` at the end of its summary.
pub(super) fn group_line_stats(
    feed: &[FeedItem],
    indices: &[usize],
    developer_mode: bool,
) -> (usize, usize) {
    let mut total = (0, 0);
    for &index in indices {
        let FeedItem::Tool {
            id,
            tool_name,
            input,
            output,
            diff,
            ..
        } = &feed[index]
        else {
            continue;
        };
        let parsed = legacy_code_mode_calls(
            tool_name,
            input,
            has_runtime_code_mode_children(feed, index, id),
            developer_mode,
        );
        if parsed.is_empty() {
            if let Some((added, removed)) =
                tool_line_stats(tool_name, input, output.as_ref(), diff.as_deref())
            {
                total.0 += added;
                total.1 += removed;
            }
        } else {
            for call in parsed {
                if let Some((added, removed)) =
                    tool_line_stats(&call.tool_name, &call.input, None, None)
                {
                    total.0 += added;
                    total.1 += removed;
                }
            }
        }
    }
    total
}

fn count_patch_lines(patch: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        match line.as_bytes().first() {
            Some(b'+') => added += 1,
            Some(b'-') => removed += 1,
            _ => {}
        }
    }
    (added, removed)
}

fn changed_line_counts(old: &str, new: &str) -> (usize, usize) {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let prefix = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(a, b)| a == b)
        .count();
    let room = old_lines.len().min(new_lines.len()) - prefix;
    let suffix = old_lines
        .iter()
        .rev()
        .zip(new_lines.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    (
        new_lines.len() - prefix - suffix,
        old_lines.len() - prefix - suffix,
    )
}

/// The file a tool reads or writes, from its input.
pub fn tool_file_path(input: &Value) -> Option<&str> {
    json_str(input, &["file_path", "path", "filePath"])
}

/// The path of an image file a read step opened, for its inline preview.
pub fn image_read_path<'v>(tool_name: &str, input: &'v Value) -> Option<&'v str> {
    if step_kind(tool_name) != StepKind::Read {
        return None;
    }
    let path = tool_file_path(input)?;
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif"
    )
    .then_some(path)
}

/// A Code Mode script may be named after the shell tool it calls, but the
/// script itself is JavaScript, not a command line.
pub fn command_script(input: &Value) -> Option<&str> {
    json_str(input, &["code", "source"])
}

/// Formatted source code extracted from a `codeMode` or `html_render` tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCodePreview<'a> {
    pub label: &'static str,
    pub lang: &'static str,
    pub code: Cow<'a, str>,
}

/// Extracts unescaped code/markup from `codeMode` or `html_render` inputs for bounded preview.
pub fn tool_code_preview<'a>(tool_name: &str, input: &'a Value) -> Option<ToolCodePreview<'a>> {
    let lower = tool_name.to_ascii_lowercase();
    match lower.as_str() {
        "codemode" | "code_mode" => {
            let code = command_script(input)?;
            Some(ToolCodePreview {
                label: "JavaScript",
                lang: "javascript",
                code: Cow::Borrowed(code),
            })
        }
        _ if cowork_protocol::html_render::is_html_render_tool_name(tool_name)
            || cowork_protocol::html_render::is_html_preview_tool_name(tool_name) =>
        {
            let html = json_str(input, &["html"])?;
            Some(ToolCodePreview {
                label: "HTML",
                lang: "html",
                code: Cow::Borrowed(html),
            })
        }
        _ => None,
    }
}

fn command_shell(program: &str) -> bool {
    matches!(
        path_basename(program),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish"
    )
}

fn shell_script<S: AsRef<str>>(argv: &[S]) -> Option<&str> {
    let [shell, flag, script] = argv else {
        return None;
    };
    (command_shell(shell.as_ref()) && matches!(flag.as_ref(), "-c" | "-lc"))
        .then_some(script.as_ref())
}

/// Codex sends a shell-quoted string; other tools send argv. Unwrap only a
/// standalone shell invocation. Keep the original text for ordinary commands.
pub fn command_line(input: &Value) -> Option<String> {
    let line = match json_val(input, &["command", "cmd", "script"])? {
        Value::String(s) => {
            let s = s.trim();
            if command_shell(s.split_whitespace().next()?)
                && let Some(argv) = shlex::split(s)
                && let Some(script) = shell_script(&argv)
            {
                script.to_string()
            } else {
                s.to_string()
            }
        }
        Value::Array(parts) => {
            let words: Vec<_> = parts.iter().map(Value::as_str).collect::<Option<_>>()?;
            shell_script(&words).map_or_else(|| words.join(" "), str::to_string)
        }
        _ => return None,
    };
    (!line.trim().is_empty()).then_some(line)
}

/// A tool's plain-text output (a command's stdout and stderr), if it has one.
pub fn tool_text_output(output: &Value) -> Option<String> {
    match output {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Object(_) => {
            let stdout = json_str(output, &["stdout", "output", "aggregatedOutput"]);
            let stderr = json_str(output, &["stderr"]);
            match (stdout, stderr) {
                (Some(out), Some(err)) => Some(format!("{out}\n{err}")),
                (Some(out), None) => Some(out.to_string()),
                (None, Some(err)) => Some(err.to_string()),
                (None, None) => {
                    json_str(output, &["text", "content", "result"]).map(str::to_string)
                }
            }
        }
        _ => None,
    }
}

/// The prompt a subagent was started with, from its spawning tool's input.
pub fn agent_prompt(input: &Value) -> Option<&str> {
    json_str(input, &["prompt", "task", "message", "instructions"])
}

fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or("").trim()
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Formats a tool call for timeline display and expandable detail cards.
pub fn format_tool_card(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    error: Option<&str>,
    status: ToolRunStatus,
) -> ToolCardFormatted {
    let lower = tool_name.to_ascii_lowercase();
    let title = humanize_tool_name(tool_name);
    let mut details: Vec<(String, String)> = Vec::new();

    let subtitle = match lower.as_str() {
        "bash" | "commandexecution" | "command_execution" => {
            let cmd = json_str(input, &["command", "cmd", "script"]).unwrap_or("");
            let desc = json_str(input, &["description"]);
            if !cmd.is_empty() {
                details.push(("Command".to_string(), cmd.to_string()));
            }
            if let Some(cwd) = json_str(input, &["cwd", "workdir"]) {
                details.push(("Directory".to_string(), middle_truncate_path(cwd, 64)));
            }
            desc.map(str::to_string).unwrap_or_else(|| cmd.to_string())
        }
        "read" | "read_file" | "readfile" => {
            let path = json_str(input, &["file_path", "path", "filePath"]).unwrap_or("");
            if !path.is_empty() {
                details.push(("Path".to_string(), path.to_string()));
            }
            path.to_string()
        }
        "write" | "write_file" | "writefile" | "edit" | "edit_file" | "editfile" => {
            let path = json_str(input, &["file_path", "path", "filePath"]).unwrap_or("");
            if !path.is_empty() {
                details.push(("File".to_string(), path.to_string()));
            }
            path.to_string()
        }
        "nativefilesearch" => "Searching files".to_string(),
        "nativegooglemaps" => {
            let queries = native_search_queries(input);
            if !queries.is_empty() {
                details.push(("Queries".to_string(), queries.join("\n")));
                format!("Searching Maps: {}", compact_query_list(&queries, 2))
            } else {
                "Searching Google Maps".to_string()
            }
        }
        "nativemcpservertool" => {
            let tool = json_str(input, &["name", "toolName"]).unwrap_or("tool");
            let server = json_str(input, &["server_name", "serverName"]).unwrap_or("MCP server");
            details.push(("Server".to_string(), server.to_string()));
            details.push(("Tool".to_string(), tool.to_string()));
            format!("{tool} on {server}")
        }
        "websearch" | "web_search" | "nativewebsearch" => {
            let queries = native_search_queries(input);
            if !queries.is_empty() {
                details.push(("Queries".to_string(), queries.join("\n")));
                format!("Searching for: {}", compact_query_list(&queries, 2))
            } else {
                let query = json_str(input, &["query", "q"]).unwrap_or("");
                if !query.is_empty() {
                    details.push(("Query".to_string(), query.to_string()));
                    format!("Searching for: {query}")
                } else {
                    "Searching the web".to_string()
                }
            }
        }
        "nativeurlcontext" => {
            let urls = input
                .get("urls")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if !urls.is_empty() {
                details.push(("URLs".to_string(), urls.join("\n")));
            }
            format!(
                "Opening {} page{}",
                urls.len(),
                if urls.len() == 1 { "" } else { "s" }
            )
        }
        "webfetch" | "web_fetch" => {
            let url = json_str(input, &["url"]).unwrap_or("");
            if !url.is_empty() {
                details.push(("URL".to_string(), url.to_string()));
                format!("Fetching: {url}")
            } else {
                String::new()
            }
        }
        "grep" | "glob" | "find" => {
            let pattern = json_str(input, &["pattern", "query"]).unwrap_or("");
            if !pattern.is_empty() {
                details.push(("Pattern".to_string(), pattern.to_string()));
            }
            if let Some(path) = json_str(input, &["path", "cwd"]) {
                details.push(("Path".to_string(), middle_truncate_path(path, 56)));
            }
            pattern.to_string()
        }
        "todowrite" | "todo_write" => {
            let count = json_val(input, &["todos", "items"])
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if count > 0 {
                format!(
                    "{count} checklist item{}",
                    if count == 1 { "" } else { "s" }
                )
            } else {
                "Updated checklist".to_string()
            }
        }
        "spawnagent" | "spawn_agent" => {
            let target = json_str(input, &["nickname", "title", "role", "agent"])
                .or_else(|| json_str(input, &["task", "prompt"]));
            target.map(str::to_string).unwrap_or_default()
        }
        "waitforagent" | "wait_for_agent" => json_str(input, &["agentId", "id", "target"])
            .map(str::to_string)
            .unwrap_or_default(),
        _ => json_str(
            input,
            &["path", "file_path", "url", "query", "command", "question"],
        )
        .map(str::to_string)
        .unwrap_or_default(),
    };

    if let Some(err) = error.filter(|e| !e.trim().is_empty()) {
        details.push(("Error".to_string(), err.trim().to_string()));
    } else if let Some(out) = output {
        if let Some(exit_code) = json_val(out, &["exitCode", "exit_code"]) {
            details.push(("Exit code".to_string(), value_as_string(exit_code)));
        }
        if lower == "nativegooglemaps" {
            if let Some(count) = out
                .get("placeCount")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
            {
                details.push(("Places".to_string(), count.to_string()));
            }
            if let Some(places) = out
                .get("places")
                .and_then(Value::as_array)
                .filter(|places| !places.is_empty())
            {
                let lines: Vec<String> = places
                    .iter()
                    .take(5)
                    .map(|place| {
                        let name = json_str(place, &["name"]).unwrap_or("Unnamed place");
                        let rating = place.get("rating").map(value_as_string).unwrap_or_default();
                        if rating.is_empty() {
                            name.to_string()
                        } else {
                            format!("{name} — {rating}")
                        }
                    })
                    .collect();
                details.push(("Top places".to_string(), lines.join("\n")));
            }
        }
        if lower == "nativeurlcontext" {
            if let Some(count) = out.get("resultCount").and_then(Value::as_u64) {
                details.push(("Results".to_string(), count.to_string()));
            }
            if let Some(failed) = out
                .get("failedUrls")
                .and_then(Value::as_array)
                .filter(|failed| !failed.is_empty())
            {
                let lines: Vec<String> = failed
                    .iter()
                    .take(4)
                    .map(|entry| {
                        let url = json_str(entry, &["url"]).unwrap_or("URL");
                        let status = json_str(entry, &["status"]).unwrap_or("error");
                        format!("{url} — {status}")
                    })
                    .collect();
                details.push(("Retrieval issues".to_string(), lines.join("\n")));
            }
        }
        if lower == "nativefilesearch" {
            if let Some(count) = out
                .get("retrievalCount")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
            {
                details.push(("Retrieved chunks".to_string(), count.to_string()));
            }
            if let Some(results) = out
                .get("results")
                .and_then(Value::as_array)
                .filter(|results| !results.is_empty())
            {
                let lines: Vec<String> = results
                    .iter()
                    .take(4)
                    .map(|entry| {
                        let title = json_str(entry, &["title"]).unwrap_or("Untitled chunk");
                        let text = json_str(entry, &["text"]).unwrap_or("");
                        if text.is_empty() {
                            title.to_string()
                        } else {
                            format!("{title} — {}", truncate_text(text, 90))
                        }
                    })
                    .collect();
                details.push(("Retrieved context".to_string(), lines.join("\n")));
            }
        }
        if lower == "nativemcpservertool"
            && let Some(text) = json_str(out, &["text"])
        {
            details.push(("Text result".to_string(), truncate_text(text, 400)));
        }
        if matches!(
            lower.as_str(),
            "websearch" | "web_search" | "nativewebsearch"
        ) {
            if let Some(count) = out
                .get("imageCount")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
            {
                details.push(("Images".to_string(), count.to_string()));
            }
            if let Some(results) = out
                .get("results")
                .and_then(Value::as_array)
                .filter(|r| !r.is_empty())
            {
                let lines: Vec<String> = results
                    .iter()
                    .take(5)
                    .map(|item| {
                        let title = json_str(item, &["title"]).unwrap_or("Untitled");
                        let url = json_str(item, &["url"]).unwrap_or("");
                        if url.is_empty() {
                            title.to_string()
                        } else {
                            format!("{title} — {url}")
                        }
                    })
                    .collect();
                if !lines.is_empty() {
                    details.push(("Sources".to_string(), lines.join("\n")));
                }
            }
        }
        if matches!(status, ToolRunStatus::Completed)
            && let Some(summary) = summarize_ask_or_generic_output(&lower, out)
        {
            details.push(("Result".to_string(), summary));
        }
    }

    let final_subtitle = if !subtitle.is_empty() {
        subtitle
    } else {
        match status {
            ToolRunStatus::Pending => "Preparing…".to_string(),
            ToolRunStatus::Running => "Running…".to_string(),
            ToolRunStatus::Completed => "Completed".to_string(),
            ToolRunStatus::Failed => "Finished with an issue".to_string(),
            ToolRunStatus::Declined => "Denied".to_string(),
        }
    };

    ToolCardFormatted {
        title,
        subtitle: final_subtitle,
        details,
    }
}

fn summarize_ask_or_generic_output(lower_name: &str, out: &Value) -> Option<String> {
    if lower_name.starts_with("native") {
        return None;
    }
    if lower_name == "ask"
        && let Some(answer) = json_str(out, &["answer"])
    {
        return Some(if answer == ASK_SKIP_TOKEN {
            "Skipped".to_string()
        } else {
            truncate_text(answer, 90)
        });
    }
    if let Some(msg) = json_str(out, &["summary", "message", "status"]) {
        return Some(truncate_text(msg, 90));
    }
    None
}

/// Stable content fingerprint of every field `extract_tool_diff` inspects, so cached interactive
/// `DiffState` instances invalidate whenever a live tool update or rehydration changes the diff.
pub fn tool_diff_fingerprint(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    raw_diff: Option<&str>,
) -> u64 {
    let mut h = DefaultHasher::new();
    tool_name.hash(&mut h);
    raw_diff.hash(&mut h);
    output
        .and_then(|v| json_str(v, &["diff", "patch", "unifiedDiff"]))
        .hash(&mut h);
    json_str(input, &["patch", "diff"]).hash(&mut h);
    json_str(input, &["file_path", "path", "filePath"]).hash(&mut h);
    input
        .get("old_string")
        .or_else(|| input.get("oldString"))
        .and_then(Value::as_str)
        .hash(&mut h);
    input
        .get("new_string")
        .or_else(|| input.get("newString"))
        .and_then(Value::as_str)
        .hash(&mut h);
    input.get("content").and_then(Value::as_str).hash(&mut h);
    h.finish()
}

/// Builds parsed `FileDiff` objects for `rune_kit::diff::DiffView` when a tool has a patch
/// or old/new file edit inputs.
pub fn extract_tool_diff(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    raw_diff: Option<&str>,
) -> Option<Vec<FileDiff>> {
    if let Some(patch) = raw_diff.filter(|s| !s.trim().is_empty()) {
        let parsed = diff::parse(patch);
        if !parsed.is_empty() {
            return Some(parsed);
        }
    }
    if let Some(out_diff) = output
        .and_then(|v| json_str(v, &["diff", "patch", "unifiedDiff"]))
        .filter(|s| !s.trim().is_empty())
    {
        let parsed = diff::parse(out_diff);
        if !parsed.is_empty() {
            return Some(parsed);
        }
    }
    if let Some(in_diff) = json_str(input, &["patch", "diff"]) {
        let parsed = diff::parse(in_diff);
        if !parsed.is_empty() {
            return Some(parsed);
        }
    }

    let lower = tool_name.to_ascii_lowercase();
    let path = json_str(input, &["file_path", "path", "filePath"]).unwrap_or("file");
    if matches!(lower.as_str(), "edit" | "edit_file" | "editfile") {
        let old = input
            .get("old_string")
            .or_else(|| input.get("oldString"))
            .and_then(Value::as_str);
        let new = input
            .get("new_string")
            .or_else(|| input.get("newString"))
            .and_then(Value::as_str);
        if let (Some(old), Some(new)) = (old, new)
            && old != new
        {
            return Some(vec![FileDiff::from_texts(path, old, new)]);
        }
    }
    if matches!(lower.as_str(), "write" | "write_file" | "writefile")
        && let Some(content) = input.get("content").and_then(Value::as_str)
        && !content.is_empty()
    {
        return Some(vec![FileDiff::from_texts(path, "", content)]);
    }
    None
}

/// Category of an interactive `@`-mention target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MentionKind {
    Skill,
    Plugin,
}

/// Entry inside the composer `@`-mention catalog.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MentionItem {
    pub kind: MentionKind,
    pub name: String,
    pub label: String,
    pub description: String,
    pub badge: String,
}

/// Sorted greedy catalog for composer and transcript `@`-mention parsing.
#[derive(Clone, Debug, Default)]
pub struct MentionCatalog {
    pub items: Vec<MentionItem>,
    pub names: Vec<String>,
    pub kind_by_name: HashMap<String, MentionKind>,
}

/// One segment of user text split between literal text and matched `@mention` chips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerSegment<'a> {
    Text {
        text: &'a str,
        start: usize,
        end: usize,
    },
    Mention {
        kind: MentionKind,
        name: String,
        raw: &'a str,
        start: usize,
        end: usize,
    },
}

/// In-progress `@query` token under the text caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveMentionQuery {
    pub start: usize,
    pub query: String,
}

fn source_badge(scope: &str) -> String {
    match scope {
        "project" => "Project".to_string(),
        "global" => "Global".to_string(),
        "user" => "User".to_string(),
        "built-in" => "Built-in".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "Skill".to_string(),
    }
}

/// Builds the live `@`-mention catalog with skills prioritized before plugins.
pub fn build_mention_catalog(skills: &[SkillSummary], plugins: &[PluginSummary]) -> MentionCatalog {
    let mut items = Vec::new();
    let mut seen_lower = HashSet::new();

    for skill in skills
        .iter()
        .filter(|s| s.enabled && !s.name.trim().is_empty())
    {
        seen_lower.insert(skill.name.to_ascii_lowercase());
        items.push(MentionItem {
            kind: MentionKind::Skill,
            name: skill.name.clone(),
            label: skill.name.clone(),
            description: skill.description.clone(),
            badge: source_badge(&skill.scope),
        });
    }

    for plugin in plugins
        .iter()
        .filter(|p| p.enabled && !p.name.trim().is_empty())
    {
        let key = plugin.name.to_ascii_lowercase();
        if seen_lower.contains(&key) {
            continue;
        }
        seen_lower.insert(key);
        items.push(MentionItem {
            kind: MentionKind::Plugin,
            name: plugin.name.clone(),
            label: plugin.display_label().to_string(),
            description: plugin
                .version
                .as_ref()
                .map(|v| format!("Plugin v{v}"))
                .unwrap_or_default(),
            badge: "Plugin".to_string(),
        });
    }

    let mut kind_by_name = HashMap::new();
    for item in &items {
        kind_by_name.entry(item.name.clone()).or_insert(item.kind);
    }
    let mut names: Vec<String> = kind_by_name.keys().cloned().collect();
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    MentionCatalog {
        items,
        names,
        kind_by_name,
    }
}

struct CachedMentionCatalogEntry {
    input_sig: u64,
    catalog: Rc<MentionCatalog>,
    catalog_sig: u64,
}

thread_local! {
    static MENTION_CATALOG_CACHE: RefCell<Option<CachedMentionCatalogEntry>> = const { RefCell::new(None) };
    static DAY_BUCKET_CACHE: RefCell<HashMap<i64, (i32, u32)>> = RefCell::new(HashMap::new());
}

/// Returns a thread-local cached `Rc<MentionCatalog>` together with its content signature.
/// Fast-paths on `(s.skills_rev, s.explorer_rev)` when non-zero (plus lengths/pointers/active
/// workspace), falling back to full skill/plugin content hashing when `skills_rev == 0`.
pub(super) fn cached_mention_catalog_for_state(s: &AppState) -> (Rc<MentionCatalog>, u64) {
    let mut h = DefaultHasher::new();
    if s.skills_rev != 0 {
        (
            1u8,
            s.skills_rev,
            s.explorer_rev,
            s.active_workspace_id.as_deref(),
            s.skills.len(),
            s.skills.as_ptr() as usize,
            s.plugins.len(),
            s.plugins.as_ptr() as usize,
        )
            .hash(&mut h);
        for p in &s.plugins {
            (
                p.enabled,
                p.name.as_str(),
                p.display_name.as_deref(),
                p.version.as_deref(),
            )
                .hash(&mut h);
        }
    } else {
        (0u8, s.skills.len(), s.plugins.len()).hash(&mut h);
        for sk in &s.skills {
            (
                sk.enabled,
                sk.name.as_str(),
                sk.description.as_str(),
                sk.scope.as_str(),
            )
                .hash(&mut h);
        }
        for p in &s.plugins {
            (
                p.enabled,
                p.name.as_str(),
                p.display_name.as_deref(),
                p.version.as_deref(),
            )
                .hash(&mut h);
        }
    }
    let input_sig = h.finish();

    MENTION_CATALOG_CACHE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(cached) = guard.as_ref()
            && cached.input_sig == input_sig
        {
            return (Rc::clone(&cached.catalog), cached.catalog_sig);
        }
        let catalog = Rc::new(build_mention_catalog(&s.skills, &s.plugins));
        let mut ch = DefaultHasher::new();
        catalog.items.hash(&mut ch);
        let catalog_sig = ch.finish();
        *guard = Some(CachedMentionCatalogEntry {
            input_sig,
            catalog: Rc::clone(&catalog),
            catalog_sig,
        });
        (catalog, catalog_sig)
    })
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` must already be ASCII lowercase).
pub(super) fn ascii_contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn boundary_before(text: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    text[..byte_idx]
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace)
}

fn is_mention_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.'
}

fn match_mention_at(
    text: &str,
    at_idx: usize,
    catalog: &MentionCatalog,
) -> Option<(String, MentionKind, usize)> {
    let after_at = &text[at_idx + 1..];
    for name in &catalog.names {
        if after_at.len() < name.len() || !after_at.is_char_boundary(name.len()) {
            continue;
        }
        let candidate = &after_at[..name.len()];
        if !candidate.eq_ignore_ascii_case(name) {
            continue;
        }
        let end = at_idx + 1 + name.len();
        if text[end..].chars().next().is_some_and(is_mention_name_char) {
            continue;
        }
        if let Some(&kind) = catalog.kind_by_name.get(name) {
            return Some((name.clone(), kind, end));
        }
    }
    None
}

/// Splits `text` into plain runs and matched `@mention` segments.
pub fn parse_composer_segments<'a>(
    text: &'a str,
    catalog: &MentionCatalog,
) -> Vec<ComposerSegment<'a>> {
    if text.is_empty() {
        return Vec::new();
    }
    if catalog.names.is_empty() || !text.contains('@') {
        return vec![ComposerSegment::Text {
            text,
            start: 0,
            end: text.len(),
        }];
    }
    let mut segments = Vec::new();
    let mut text_start = 0usize;
    let mut cursor = 0usize;

    while cursor < text.len() {
        let ch = text[cursor..].chars().next().unwrap_or('\0');
        if ch == '@'
            && boundary_before(text, cursor)
            && let Some((name, kind, end)) = match_mention_at(text, cursor, catalog)
        {
            if text_start < cursor {
                segments.push(ComposerSegment::Text {
                    text: &text[text_start..cursor],
                    start: text_start,
                    end: cursor,
                });
            }
            segments.push(ComposerSegment::Mention {
                kind,
                name,
                raw: &text[cursor..end],
                start: cursor,
                end,
            });
            cursor = end;
            text_start = end;
            continue;
        }
        cursor += ch.len_utf8();
    }

    if text_start < text.len() {
        segments.push(ComposerSegment::Text {
            text: &text[text_start..],
            start: text_start,
            end: text.len(),
        });
    }
    segments
}

/// Extracts deduped first-occurrence `TurnReference` entries from composer text.
pub fn extract_references_from_text(text: &str, catalog: &MentionCatalog) -> Vec<TurnReference> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for seg in parse_composer_segments(text, catalog) {
        if let ComposerSegment::Mention { kind, name, .. } = seg {
            let kind_str = match kind {
                MentionKind::Skill => "skill",
                MentionKind::Plugin => "plugin",
            };
            let key = format!("{kind_str}:{name}");
            if seen.insert(key) {
                out.push(TurnReference {
                    kind: kind_str.to_string(),
                    name,
                });
                if out.len() >= MAX_TURN_REFERENCES {
                    break;
                }
            }
        }
    }
    out
}

/// Detects an active `@query` ending at UTF-8 byte offset `caret`.
pub fn detect_active_mention_query(text: &str, caret: usize) -> Option<ActiveMentionQuery> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let before = &text[..caret];
    for (idx, ch) in before.char_indices().rev() {
        if ch == '@' {
            return boundary_before(text, idx).then(|| ActiveMentionQuery {
                start: idx,
                query: text[idx + 1..caret].to_string(),
            });
        }
        if ch.is_whitespace() {
            return None;
        }
    }
    None
}

/// Filters mention items case-insensitively by name, label, or description.
pub fn filter_mention_items<'a>(
    catalog: &'a MentionCatalog,
    query: &str,
    limit: usize,
) -> Vec<&'a MentionItem> {
    let q = query.trim().to_ascii_lowercase();
    catalog
        .items
        .iter()
        .filter(|item| {
            q.is_empty()
                || ascii_contains_ignore_case(&item.name, &q)
                || ascii_contains_ignore_case(&item.label, &q)
                || ascii_contains_ignore_case(&item.description, &q)
        })
        .take(limit)
        .collect()
}

/// Cleaned visible user message separating display prose from protocol wrappers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleUserMessage {
    pub text: String,
    pub canvas_title: Option<String>,
    pub attached_names: Vec<String>,
}

/// Strips protocol `<canvas_request>` / `<spreadsheet_canvas_request>` XML envelopes and
/// trailing attachment annotations (`Attached: ...`) from rendered user bubbles.
pub fn build_visible_user_message(raw: &str) -> VisibleUserMessage {
    let mut text = raw.trim().to_string();
    let mut canvas_title = None;

    for tag in ["spreadsheet_canvas_request", "canvas_request"] {
        if let Some((start, end, inner)) = find_xml_envelope(&text, tag) {
            let parsed_title = extract_xml_tag_text(inner, "title")
                .or_else(|| extract_xml_tag_text(inner, "file_name"))
                .or_else(|| extract_xml_attr(inner, "file", "name"))
                .or_else(|| extract_xml_attr(inner, "workbook", "file_name"));
            canvas_title = Some(parsed_title.unwrap_or_else(|| "Canvas".to_string()));

            let without_instructions = strip_xml_block(inner, "assistant_instructions");
            let selection =
                extract_xml_tag_text(&without_instructions, "selection").and_then(|s| {
                    if let Some(val) = extract_xml_tag_text(&s, "value") {
                        Some(val)
                    } else if s.trim_start().starts_with('<') {
                        None
                    } else {
                        Some(s)
                    }
                });
            let prompt = extract_xml_tag_text(&without_instructions, "user_request")
                .or_else(|| extract_xml_tag_text(&without_instructions, "instruction"))
                .unwrap_or_default();

            let body = match (selection.as_deref(), prompt.as_str()) {
                (Some(sel), p) if !sel.is_empty() && !p.is_empty() => {
                    format!("\u{201C}{sel}\u{201D}\n\n{p}")
                }
                (Some(sel), _) if !sel.is_empty() => format!("\u{201C}{sel}\u{201D}"),
                (_, p) => p.to_string(),
            };

            let before = text[..start].trim();
            let after = text[end..].trim();
            text = [before, body.as_str(), after]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
        }
    }

    if let Some(stripped) = text.strip_prefix("[Canvas Collaborative Edit]") {
        canvas_title.get_or_insert_with(|| "Canvas Edit".to_string());
        text = stripped.trim().to_string();
    }

    let mut attached_names = Vec::new();
    let mut lines: Vec<&str> = text.lines().collect();
    while let Some(last) = lines.last().map(|l| l.trim()) {
        if let Some(rest) = last.strip_prefix("Attached:") {
            for part in rest.split(',') {
                let clean = part.trim().trim_matches(|c| c == '[' || c == ']');
                if !clean.is_empty() {
                    attached_names.push(clean.to_string());
                }
            }
            lines.pop();
        } else {
            break;
        }
    }
    text = lines.join("\n").trim().to_string();

    VisibleUserMessage {
        text,
        canvas_title,
        attached_names,
    }
}

fn find_xml_envelope<'a>(text: &'a str, tag: &str) -> Option<(usize, usize, &'a str)> {
    let open_prefix = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut search_from = 0usize;
    while let Some(rel_start) = text[search_from..].find(&open_prefix) {
        let start = search_from + rel_start;
        let after_name = start + open_prefix.len();
        let next = text.as_bytes().get(after_name).copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            search_from = after_name;
            continue;
        }
        let open_end = text[after_name..].find('>')? + after_name + 1;
        let rel_close = text[open_end..].find(&close)?;
        let inner = &text[open_end..open_end + rel_close];
        let total_end = open_end + rel_close + close.len();
        return Some((start, total_end, inner));
    }
    None
}

fn strip_xml_block(xml: &str, tag: &str) -> String {
    if let Some((start, end, _)) = find_xml_envelope(xml, tag) {
        let mut out = String::with_capacity(xml.len());
        out.push_str(&xml[..start]);
        out.push_str(&xml[end..]);
        out
    } else {
        xml.to_string()
    }
}

fn extract_xml_attr(xml: &str, element: &str, attr: &str) -> Option<String> {
    let elem_prefix = format!("<{element}");
    let elem_start = xml.find(&elem_prefix)?;
    let after_elem = &xml[elem_start + elem_prefix.len()..];
    let elem_end = after_elem.find('>')?;
    let attrs = &after_elem[..elem_end];
    let needle = format!("{attr}=\"");
    let mut search_from = 0usize;
    while let Some(rel_idx) = attrs[search_from..].find(&needle) {
        let idx = search_from + rel_idx;
        let prev_ok = idx == 0
            || attrs[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if !prev_ok {
            search_from = idx + needle.len();
            continue;
        }
        let val_start = idx + needle.len();
        let val_end = attrs[val_start..].find('"')?;
        let decoded = unescape_xml(&attrs[val_start..val_start + val_end]);
        let trimmed = decoded.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    None
}

fn extract_xml_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut search_from = 0usize;
    while let Some(rel_start) = xml[search_from..].find(&open) {
        let start = search_from + rel_start;
        let after_name = start + open.len();
        let next = xml.as_bytes().get(after_name).copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            search_from = after_name;
            continue;
        }
        let open_end = xml[after_name..].find('>')? + after_name + 1;
        let end = xml[open_end..].find(&close)?;
        let decoded = unescape_xml(&xml[open_end..open_end + end]);
        let trimmed = decoded.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    None
}

fn unescape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        if let Some(after) = tail.strip_prefix("&lt;") {
            out.push('<');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&gt;") {
            out.push('>');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&quot;") {
            out.push('"');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&apos;") {
            out.push('\'');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("&amp;") {
            out.push('&');
            rest = after;
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Cleans `<workflow_result>` and `<agent_report>` JSON envelopes inside subagent transcripts.
pub fn format_agent_run_message_text(text: &str) -> String {
    if !text.contains("<workflow_result>") && !text.contains("<agent_report>") {
        return text.to_string();
    }
    let step1 = replace_xml_envelope(text, "workflow_result", format_workflow_result_body);
    replace_xml_envelope(&step1, "agent_report", format_agent_report_body)
}

fn replace_xml_envelope(input: &str, tag: &str, renderer: fn(&str) -> String) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        if let Some(end) = after_open.find(&close) {
            out.push_str(&renderer(&after_open[..end]));
            rest = &after_open[end + close.len()..];
        } else {
            out.push_str(&renderer(after_open));
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn format_workflow_result_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(s) = val.as_str() {
            let clean = s.trim();
            return if clean.is_empty() {
                String::new()
            } else {
                format!("\n\n{clean}\n\n")
            };
        }
        if let Ok(pretty) = serde_json::to_string_pretty(&val) {
            return format!("\n\n```json\n{pretty}\n```\n\n");
        }
    }
    format!("\n\n```text\n{trimmed}\n```\n\n")
}

fn format_agent_report_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(obj) = val.as_object()
        && let Some(summary) = obj.get("summary").and_then(Value::as_str)
    {
        let status = match obj.get("status").and_then(Value::as_str) {
            Some("blocked") => "blocked",
            Some("failed") => "failed",
            _ => "finished",
        };
        let quoted = summary
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut sections = vec![format!("**Report to main agent** · {status}\n\n{quoted}")];
        if let Some(files) = obj.get("filesChanged").and_then(Value::as_array)
            && !files.is_empty()
        {
            let formatted: Vec<String> = files
                .iter()
                .filter_map(Value::as_str)
                .map(|p| format!("`{p}`"))
                .collect();
            if !formatted.is_empty() {
                sections.push(format!("**Files changed:** {}", formatted.join(", ")));
            }
        }
        if let Some(read_files) = obj.get("filesRead").and_then(Value::as_array)
            && !read_files.is_empty()
        {
            sections.push(format!(
                "**Files read:** {} {}",
                read_files.len(),
                if read_files.len() == 1 {
                    "file"
                } else {
                    "files"
                }
            ));
        }
        return format!("\n\n{}\n\n", sections.join("\n\n"));
    }
    format_workflow_result_body(trimmed)
}

/// Visual attachment category matching `FileAttachment.tsx`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentCategory {
    Image,
    Spreadsheet,
    Pdf,
    Word,
    Presentation,
    Audio,
    Video,
    Generic,
}

/// Resolved presentation attributes for an attachment pill/card.
#[derive(Clone, Debug)]
pub struct AttachmentDisplayInfo {
    pub filename: String,
    pub mime_type: String,
    pub subtitle: String,
    pub category: AttachmentCategory,
    pub decoded_image_bytes: Option<Vec<u8>>,
    pub path: Option<String>,
}

/// Computes attachment presentation metadata without eagerly decoding inline base64 payloads.
pub(super) fn attachment_display_info_meta(
    part: &TurnAttachmentInputPart,
) -> AttachmentDisplayInfo {
    let (filename, mime_type, path) = match part {
        TurnAttachmentInputPart::InlineFile {
            filename,
            mime_type,
            ..
        } => (filename.clone(), mime_type.clone(), None),
        TurnAttachmentInputPart::UploadedFile {
            filename,
            path,
            mime_type,
        } => (filename.clone(), mime_type.clone(), Some(path.clone())),
    };

    let ext = filename
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let lower_mime = mime_type.to_ascii_lowercase();

    let (category, subtitle) = if lower_mime.starts_with("image/")
        || matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg"
        ) {
        (AttachmentCategory::Image, "Image attachment")
    } else if matches!(ext.as_str(), "csv") {
        (AttachmentCategory::Spreadsheet, "CSV spreadsheet")
    } else if matches!(ext.as_str(), "xlsx" | "xls" | "ods") || lower_mime.contains("spreadsheet") {
        (AttachmentCategory::Spreadsheet, "Spreadsheet")
    } else if ext == "pdf" || lower_mime == "application/pdf" {
        (AttachmentCategory::Pdf, "PDF document")
    } else if matches!(ext.as_str(), "doc" | "docx" | "rtf")
        || lower_mime.contains("wordprocessing")
    {
        (AttachmentCategory::Word, "Word document")
    } else if matches!(ext.as_str(), "ppt" | "pptx" | "key") || lower_mime.contains("presentation")
    {
        (AttachmentCategory::Presentation, "Presentation")
    } else if lower_mime.starts_with("audio/")
        || matches!(ext.as_str(), "mp3" | "wav" | "m4a" | "ogg" | "flac")
    {
        (AttachmentCategory::Audio, "Audio attachment")
    } else if lower_mime.starts_with("video/")
        || matches!(ext.as_str(), "mp4" | "mov" | "webm" | "mkv")
    {
        (AttachmentCategory::Video, "Video attachment")
    } else {
        (AttachmentCategory::Generic, "File attachment")
    };

    AttachmentDisplayInfo {
        filename,
        mime_type,
        subtitle: subtitle.to_string(),
        category,
        decoded_image_bytes: None,
        path,
    }
}

/// Computes display filename, category, type subtitle, and decoded image bytes if inline.
pub fn attachment_display_info(part: &TurnAttachmentInputPart) -> AttachmentDisplayInfo {
    let mut info = attachment_display_info_meta(part);
    if let TurnAttachmentInputPart::InlineFile {
        content_base64,
        mime_type,
        ..
    } = part
        && mime_type.starts_with("image/")
    {
        info.decoded_image_bytes = base64::engine::general_purpose::STANDARD
            .decode(content_base64.trim())
            .ok();
    }
    info
}

/// Truncates `filename` from the middle while preserving its `.ext` suffix.
pub fn truncate_filename_preserve_ext(filename: &str, max_chars: usize) -> String {
    let len = filename.chars().count();
    if len <= max_chars || max_chars < 6 {
        return filename.to_string();
    }
    if let Some(dot) = filename.rfind('.')
        && dot > 0
        && dot + 1 < filename.len()
    {
        let ext = &filename[dot..];
        let ext_len = ext.chars().count();
        if ext_len + 3 < max_chars {
            let keep = max_chars - ext_len - 1;
            let stem: String = filename[..dot].chars().take(keep).collect();
            return format!("{stem}…{ext}");
        }
    }
    truncate_text(filename, max_chars)
}

/// Formats approval reason codes from `InteractionCard.tsx`.
pub fn approval_risk_label(reason_code: &str) -> String {
    match reason_code {
        "requires_manual_review" => "Needs your review".to_string(),
        "sandbox_denied_escalation" => "Run outside the OS sandbox".to_string(),
        "outside_allowed_scope" => "Outside the allowed scope".to_string(),
        "matches_dangerous_pattern" => "Potentially dangerous command".to_string(),
        "contains_shell_control_operator" => "Contains shell control operators".to_string(),
        "file_read_command_requires_review" => "File read needs review".to_string(),
        "safe_auto_approved" => "Auto-approved".to_string(),
        other => {
            let words = other.replace('_', " ");
            let mut chars = words.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                None => "Needs review".to_string(),
            }
        }
    }
}

/// Active child subagent predicates (`chatLogic.ts`).
pub fn is_active_child_agent(agent: &ThreadAgentSummary) -> bool {
    let status = agent.status.to_ascii_lowercase();
    !matches!(
        status.as_str(),
        "closed" | "completed" | "failed" | "errored" | "error" | "cancelled" | "canceled"
    ) && agent.completed_at.is_none()
}

pub fn count_active_child_agents(agents: &[ThreadAgentSummary]) -> usize {
    agents.iter().filter(|a| is_active_child_agent(a)).count()
}

pub fn active_child_agent_labels(agents: &[ThreadAgentSummary]) -> Vec<String> {
    agents
        .iter()
        .filter(|a| is_active_child_agent(a))
        .filter_map(|a| {
            let name = a.name.trim();
            if !name.is_empty() {
                Some(name.to_string())
            } else {
                a.role
                    .as_ref()
                    .map(|r| r.trim().to_string())
                    .filter(|s| !s.is_empty())
            }
        })
        .collect()
}

/// Day separator bucket key `(year, ordinal_day)` in local timezone.
pub fn day_bucket_key(timestamp_ms: i64) -> Option<(i32, u32)> {
    if timestamp_ms <= 0 {
        return None;
    }
    let minute_key = timestamp_ms / 60_000;
    if let Some(hit) = DAY_BUCKET_CACHE.with(|cache| cache.borrow().get(&minute_key).copied()) {
        return Some(hit);
    }
    let dt = Local.timestamp_millis_opt(timestamp_ms).single()?;
    let bucket = (dt.year(), dt.ordinal());
    DAY_BUCKET_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= 128 {
            map.clear();
        }
        map.insert(minute_key, bucket);
    });
    Some(bucket)
}

/// Local-timezone `(year, ordinal_day)` bucket for `now_secs`, matching `format_day_separator`.
pub(super) fn local_day_bucket(now_secs: f64) -> (i32, u32) {
    let now_dt: DateTime<Local> = if now_secs > 1_000_000.0 {
        Local
            .timestamp_opt(now_secs as i64, 0)
            .single()
            .unwrap_or_else(Local::now)
    } else {
        Local::now()
    };
    (now_dt.year(), now_dt.ordinal())
}

/// Human-friendly day separator label (`Today`, `Yesterday`, or `Mon, Nov 14`).
pub fn format_day_separator(timestamp_ms: i64, now_secs: f64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(timestamp_ms).single() else {
        return String::new();
    };
    let now_dt: DateTime<Local> = if now_secs > 1_000_000.0 {
        Local
            .timestamp_opt(now_secs as i64, 0)
            .single()
            .unwrap_or_else(Local::now)
    } else {
        Local::now()
    };
    let date = dt.date_naive();
    let today = now_dt.date_naive();
    if date == today {
        return "Today".to_string();
    }
    if let Some(yesterday) = today.pred_opt()
        && date == yesterday
    {
        return "Yesterday".to_string();
    }
    if dt.year() == now_dt.year() {
        dt.format("%a, %b %-d").to_string()
    } else {
        dt.format("%b %-d, %Y").to_string()
    }
}

/// Composer submit button visual mode (`getComposerSubmitState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitMode {
    Send,
    SteerReady,
    SteerPending,
}

/// Computed composer submit status & hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerSubmitState {
    pub pending: bool,
    pub disabled: bool,
    pub mode: SubmitMode,
    pub busy_hint: Option<&'static str>,
}

/// Computes composer send/steer button state matching `getComposerSubmitState` + `composerBusyHint`.
pub fn compute_composer_submit_state(
    busy: bool,
    has_blocking_overlay: bool,
    composer_text: &str,
    attachment_count: usize,
    submitting: bool,
    pending_steer: Option<&PendingSteerState>,
    connected_active: bool,
) -> ComposerSubmitState {
    let trimmed = composer_text.trim();
    let has_input = !trimmed.is_empty() || attachment_count > 0;
    let steer_matches =
        busy && has_input && pending_steer.is_some_and(|p| p.text.trim() == trimmed);

    if submitting {
        let mode = if busy {
            SubmitMode::SteerPending
        } else {
            SubmitMode::Send
        };
        return ComposerSubmitState {
            pending: true,
            disabled: true,
            mode,
            busy_hint: Some(if mode == SubmitMode::SteerPending {
                "Sending guidance. Stop remains available."
            } else {
                "Sending message. Waiting for the run to start."
            }),
        };
    }

    let mode = if busy && steer_matches {
        SubmitMode::SteerPending
    } else if busy {
        SubmitMode::SteerReady
    } else {
        SubmitMode::Send
    };
    let disabled =
        has_blocking_overlay || !has_input || steer_matches || (busy && !connected_active);

    let busy_hint = match mode {
        SubmitMode::SteerPending => {
            Some("Guidance sent. Waiting for the current run to accept it.")
        }
        SubmitMode::SteerReady if !disabled => Some("Enter to send guidance"),
        _ => None,
    };

    ComposerSubmitState {
        pending: false,
        disabled,
        mode,
        busy_hint,
    }
}

/// Extracts display domain (`example.com` without `www.`) from an external URL.
pub fn display_domain(site_url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(site_url)
        && let Some(host) = parsed.host_str()
    {
        return host.strip_prefix("www.").unwrap_or(host).to_string();
    }
    site_url.to_string()
}

/// Returns `true` when `site_url` is an opaque Google Search grounding redirect URL
/// whose host (`vertexaisearch.cloud.google.com`) should not be shown to users.
pub fn is_grounding_redirect_url(site_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(site_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("vertexaisearch.cloud.google.com")
        && parsed.path().starts_with("/grounding-api-redirect/")
}

/// Class-level source category shown in the Sources sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolSourceKind {
    WebSearch,
    Visualize,
    Mcp { server: String },
    Other,
}

/// Formats an MCP server slug (e.g. `google_calendar`, `gmail`) into a clean display label.
fn humanize_mcp_server_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "MCP".to_string();
    }
    // Preserve caller-supplied mixed-case names (e.g. "GitHub", "GoogleDrive").
    if trimmed.chars().any(|c| c.is_ascii_uppercase()) && !trimmed.contains('_') {
        return trimmed.to_string();
    }
    trimmed
        .split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "github" => "GitHub".to_string(),
            "youtube" => "YouTube".to_string(),
            "mcp" => "MCP".to_string(),
            "api" => "API".to_string(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Classifies a tool call into one of the high-level source classes surfaced in the Sources sidebar:
/// `Web Search`, `Visualize`, one entry per MCP server, or `Other` (hidden from Sources).
pub fn classify_tool_source(tool_name: &str, input: &Value) -> ToolSourceKind {
    let lower = tool_name.to_ascii_lowercase();
    if lower == "nativemcpservertool" {
        let raw_server = json_str(input, &["server_name", "serverName"]).unwrap_or("MCP");
        return ToolSourceKind::Mcp {
            server: humanize_mcp_server_name(raw_server),
        };
    }
    if let Some(rest) = tool_name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
    {
        return ToolSourceKind::Mcp {
            server: humanize_mcp_server_name(server),
        };
    }
    if cowork_protocol::html_render::is_html_render_tool_name(tool_name)
        || cowork_protocol::html_render::is_html_preview_tool_name(tool_name)
        || (matches!(lower.as_str(), "codemode" | "code_mode")
            && json_str(input, &["code"]).is_some_and(|code| {
                code.contains("tools.html_render(") || code.contains("tools.html_preview(")
            }))
    {
        return ToolSourceKind::Visualize;
    }
    if matches!(
        lower.as_str(),
        "websearch"
            | "web_search"
            | "nativewebsearch"
            | "webfetch"
            | "web_fetch"
            | "nativeurlcontext"
            | "nativegooglemaps"
    ) {
        return ToolSourceKind::WebSearch;
    }
    ToolSourceKind::Other
}

/// Extracts structured external `http(s)` links (with optional titles) from a tool's output
/// and fetch-style input, capped to keep large payloads fast.
pub fn extract_tool_urls(output: Option<&Value>, input: &Value) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    const MAX_LINKS: usize = 30;

    let mut push = |url: &str, title: Option<&str>| {
        if out.len() >= MAX_LINKS {
            return;
        }
        let trimmed = url.trim();
        let is_http = trimmed.starts_with("https://") || trimmed.starts_with("http://");
        if !is_http || !seen.insert(trimmed.to_string()) {
            return;
        }
        let clean_title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        out.push((trimmed.to_string(), clean_title));
    };

    if let Some(url) = json_str(input, &["url"]) {
        push(url, json_str(input, &["title"]));
    }

    fn walk(value: &Value, depth: usize, push: &mut impl FnMut(&str, Option<&str>)) {
        if depth > 6 {
            return;
        }
        match value {
            Value::Array(items) => {
                for item in items {
                    walk(item, depth + 1, push);
                }
            }
            Value::Object(map) => {
                let url = ["url", "uri", "sourceUrl", "source_url", "href"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str));
                if let Some(u) = url {
                    let title = ["title", "name", "label"]
                        .iter()
                        .find_map(|k| map.get(*k).and_then(Value::as_str));
                    push(u, title);
                }
                for v in map.values() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        walk(v, depth + 1, push);
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(out_val) = output {
        walk(out_val, 0, &mut push);
    }
    out
}

/// Human-friendly display labels computed for a citation source row or popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDisplay {
    pub primary: String,
    pub secondary: Option<String>,
    pub is_redirect: bool,
    pub tooltip: String,
}

fn normalize_domain_label(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("www.")
        .or_else(|| trimmed.strip_prefix("WWW."))
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// Formats a citation source for display, hiding opaque Google grounding redirect hosts
/// and avoiding redundant `domain` / `title` duplication.
pub fn format_source_display(
    site_url: &str,
    title: Option<&str>,
    domain: Option<&str>,
) -> SourceDisplay {
    let trimmed_url = site_url.trim();
    let is_redirect = is_grounding_redirect_url(trimmed_url);
    let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
    let clean_domain = domain
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("vertexaisearch.cloud.google.com"));

    if is_redirect {
        let primary = clean_title
            .or(clean_domain)
            .unwrap_or("Google Search source")
            .to_string();
        let secondary = clean_domain
            .filter(|d| normalize_domain_label(d) != normalize_domain_label(&primary))
            .map(str::to_string);
        let tooltip = format!("Open {primary} (via Google Search)");
        return SourceDisplay {
            primary,
            secondary,
            is_redirect: true,
            tooltip,
        };
    }

    let host = clean_domain
        .map(|d| d.strip_prefix("www.").unwrap_or(d).to_string())
        .unwrap_or_else(|| display_domain(trimmed_url));

    let (primary, secondary) = match clean_title {
        Some(t) if normalize_domain_label(t) != normalize_domain_label(&host) => {
            (t.to_string(), Some(host))
        }
        _ => (host, None),
    };

    SourceDisplay {
        primary,
        secondary,
        is_redirect: false,
        tooltip: trimmed_url.to_string(),
    }
}

/// Derives whether the active workspace runtime has an active WebSocket reconnect banner.
pub fn workspace_is_reconnecting(runtime: Option<&WorkspaceRuntime>) -> bool {
    runtime.is_some_and(|rt| rt.reconnecting)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn feed_window_pages_displayable_items_in_order() {
        let feed = [
            crate::demo_text("first", FeedMessageRole::User, "hello", 1),
            crate::demo_text("second", FeedMessageRole::Assistant, "reply", 2),
            crate::demo_text("retry", FeedMessageRole::User, HIDDEN_RETRY_TURN_PROMPT, 3),
            FeedItem::System {
                id: "system".into(),
                message: "debug".into(),
                timestamp_ms: 4,
            },
            crate::demo_text("last", FeedMessageRole::Assistant, "done", 5),
            FeedItem::Todos {
                id: "todos".into(),
                items: vec![],
                timestamp_ms: 6,
            },
        ];
        let window = |dev, count| {
            let (items, hidden) = select_feed_window(&feed, dev, count);
            (
                items
                    .into_iter()
                    .map(|i| item_id(&feed[i]))
                    .collect::<Vec<_>>(),
                hidden,
            )
        };
        assert_eq!(window(false, 2), (vec!["second", "last"], 1));
        assert_eq!(window(true, 2), (vec!["system", "last"], 2));
        assert_eq!(window(false, 0), (vec!["last"], 2));
        assert_eq!(window(false, 80), (vec!["first", "second", "last"], 0));
    }

    #[test]
    fn saved_code_mode_wrappers_only_fold_matching_successful_scripts() {
        use crate::demo_tool;
        use ToolRunStatus::{Completed, Failed};

        let cmd = json!({ "command": "bash -c 'git status'" });
        let script = json!({ "code": "await tools.exec_command({cmd: 'git status'})" });
        let feed = [
            demo_tool("a", "commandExecution", Completed, cmd.clone(), None, 1),
            demo_tool("b", "exec_command", Failed, script.clone(), None, 2),
            demo_tool("c", "commandExecution", Completed, cmd, None, 3),
            demo_tool("d", "exec_command", Completed, script.clone(), None, 4),
        ];
        assert_eq!(select_feed_window(&feed, false, 3), (vec![0, 1, 2], 0));
        assert_eq!(select_feed_window(&feed, true, 4).0, [0, 1, 2, 3]);
        assert_eq!(select_feed_window(&feed[3..], false, 1).0, [0]);
        assert_eq!(
            step_object(StepKind::Command, "exec_command", &script),
            "Code Mode script"
        );
    }

    #[test]
    fn cached_diffs_only_need_live_input_in_open_groups_on_the_current_page() {
        let feed = [
            crate::demo_reasoning("r", "Inspect", 1),
            crate::demo_tool("t1", "edit", ToolRunStatus::Completed, Value::Null, None, 2),
            crate::demo_text("m", FeedMessageRole::Assistant, "Done", 3),
        ];
        let mut ui = crate::views::chat::ChatUiState::default();
        ui.tool_diff_states
            .insert("t1".into(), diff::DiffState::new(Vec::new()));
        ui.toggle_tool("t1", false);
        ui.toggle_activity("activity-r", false);
        assert!(has_visible_diff(&ui, &feed, false, 3));
        assert!(!has_visible_diff(&ui, &feed, false, 1));
        ui.toggle_activity("activity-r", true);
        assert!(!has_visible_diff(&ui, &feed, false, 3));
        ui.toggle_activity("activity-r", false);
        ui.toggle_tool("t1", true);
        assert!(!has_visible_diff(&ui, &feed, false, 3));
    }

    #[test]
    fn activity_grouping_keeps_interim_assistant_text_between_groups() {
        use crate::{demo_reasoning, demo_text, demo_tool};
        use FeedMessageRole::{Assistant, User};

        let mut f = [
            demo_text("u1", User, "Check status", 100),
            demo_reasoning("r1", "Checking crate layout", 200),
            demo_text("a1", Assistant, "Looking at Cargo.toml now.", 250),
            demo_tool(
                "t1",
                "read",
                ToolRunStatus::Completed,
                json!({"path":"Cargo.toml"}),
                None,
                300,
            ),
            demo_text("a2", Assistant, "All dependencies look good.", 400),
        ];

        let (visible, _) = select_feed_window(&f, false, f.len());
        let rendered = build_chat_render_items(&f, &visible, false);
        let [
            ChatRenderItem::Row(0),
            ChatRenderItem::ActivityGroup(reasoning),
            ChatRenderItem::Row(2),
            ChatRenderItem::ActivityGroup(read),
            ChatRenderItem::Row(4),
        ] = rendered.as_slice()
        else {
            panic!("interim assistant text must separate the reasoning and tool groups");
        };
        assert_eq!(reasoning.summary_label(&f), "Thought");
        assert_eq!(read.summary_label(&f), "Read Cargo.toml");

        // Hide the interim row and end on a failed tool. Both steps now share a card,
        // even though their indices in the source feed are no longer consecutive.
        if let FeedItem::Tool { status, .. } = &mut f[3] {
            *status = ToolRunStatus::Failed;
        }
        f[2] = demo_text("retry", User, HIDDEN_RETRY_TURN_PROMPT, 250);
        let (visible, _) = select_feed_window(&f[..4], false, 4);
        for busy in [false, true] {
            let rows = build_chat_render_items(&f, &visible, busy);
            let [ChatRenderItem::Row(0), ChatRenderItem::ActivityGroup(group)] = rows.as_slice()
            else {
                panic!("adjacent visible steps must form one group");
            };
            assert_eq!(group.id, "activity-r1");
            assert_eq!(group.indices, [1, 3]);
            assert!(group.default_open);
            assert_eq!(group.is_live, busy);
            assert_eq!(group.is_retryable, !busy);
            assert!(!should_show_working_placeholder(&f, &visible, busy));
        }
    }

    #[test]
    fn finished_turns_fold_their_work_above_the_answer() {
        use crate::{demo_reasoning, demo_text, demo_tool};
        use FeedMessageRole::{Assistant, User};

        let read = |id: &str, at| {
            demo_tool(
                id,
                "read",
                ToolRunStatus::Completed,
                json!({"path":"Cargo.toml"}),
                None,
                at,
            )
        };
        let f = [
            demo_text("u1", User, "Check status", 1_000),
            demo_reasoning("r1", "Checking crate layout", 2_000),
            demo_text("a1", Assistant, "Looking at Cargo.toml now.", 3_000),
            read("t1", 4_000),
            demo_text("a2", Assistant, "All dependencies look good.", 75_000),
            demo_text("u2", User, "Thanks", 80_000),
            demo_text("a3", Assistant, "Anytime.", 81_000),
            demo_text("u3", User, "Look again", 90_000),
            read("t2", 91_000),
        ];
        let (visible, _) = select_feed_window(&f, false, f.len());
        let shape = |rows: &[ChatRenderItem]| -> Vec<String> {
            rows.iter()
                .map(|r| match r {
                    ChatRenderItem::Row(i) => item_id(&f[*i]).to_string(),
                    ChatRenderItem::ActivityGroup(g) => g.id.clone(),
                    ChatRenderItem::WorkHeader(w) => format!("header:{}", w.id),
                    ChatRenderItem::WorkDivider(id) => format!("divider:{id}"),
                })
                .collect()
        };

        // Settled: the first turn folds to its answer; the reply-only turn and the turn that
        // never answered render as before.
        let closed = fold_turn_work(
            &f,
            build_chat_render_items(&f, &visible, false),
            false,
            |_, d| d,
        );
        assert_eq!(
            shape(&closed),
            [
                "u1",
                "header:work-u1",
                "divider:work-u1",
                "a2",
                "u2",
                "a3",
                "u3",
                "activity-t2"
            ]
        );
        let ChatRenderItem::WorkHeader(work) = &closed[1] else {
            panic!("the header follows the user message");
        };
        assert_eq!(work.label(0), "Worked for 1m 14s");

        // Opened, the folded steps and interim note reappear between header and divider.
        let open = fold_turn_work(
            &f,
            build_chat_render_items(&f, &visible, false),
            false,
            |_, _| true,
        );
        assert_eq!(
            shape(&open)[..7],
            [
                "u1",
                "header:work-u1",
                "activity-r1",
                "a1",
                "activity-t1",
                "divider:work-u1",
                "a2"
            ]
        );

        // Live: the trailing turn keeps its steps in view under a ticking header.
        let live = fold_turn_work(
            &f,
            build_chat_render_items(&f, &visible, true),
            true,
            |_, d| d,
        );
        assert_eq!(shape(&live)[6..], ["u3", "header:work-u3", "activity-t2"]);
        let ChatRenderItem::WorkHeader(work) = &live[7] else {
            panic!("the live header follows the user message");
        };
        assert_eq!(work.label(103_000), "Working for 13s");

        // A page that starts mid-turn still dates the work from its user message.
        let (page, _) = select_feed_window(&f[..5], false, 3);
        let cut = fold_turn_work(
            &f,
            build_chat_render_items(&f, &page, false),
            false,
            |_, d| d,
        );
        assert_eq!(shape(&cut), ["header:work-u1", "divider:work-u1", "a2"]);
    }

    fn fact(kind: StepKind, status: ToolRunStatus, name: Option<&str>) -> StepFact {
        StepFact {
            kind,
            status,
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn summary_sentence_counts_pluralizes_and_appends_failures() {
        use StepKind::*;
        use ToolRunStatus::{Completed as Done, Failed};
        let mut steps = vec![fact(Read, Done, Some("spec.md")), fact(Command, Done, None)];
        steps.extend((0..7).map(|_| fact(Read, Done, Some("ref.png"))));
        steps.push(fact(Plan, Failed, None));
        assert_eq!(
            summary_sentence(&steps),
            "Read 8 files, ran a command, updating plan, 1 failed"
        );

        let mut steps: Vec<StepFact> = (0..9).map(|_| fact(Read, Done, Some("a.rs"))).collect();
        steps.extend((0..23).map(|_| fact(Command, Done, None)));
        assert_eq!(summary_sentence(&steps), "Read 9 files, ran 23 commands");
    }

    #[test]
    fn summary_sentence_names_only_a_lone_first_clause() {
        use StepKind::*;
        use ToolRunStatus::Completed as Done;
        let edit_and_runs = [
            fact(Edit, Done, Some("theme.rs")),
            fact(Command, Done, None),
            fact(Command, Done, None),
            fact(Command, Done, None),
        ];
        assert_eq!(
            summary_sentence(&edit_and_runs),
            "Edited theme.rs, ran 3 commands"
        );

        let mut creates: Vec<StepFact> = (0..7).map(|_| fact(Create, Done, Some("x.rs"))).collect();
        creates.extend((0..4).map(|_| fact(Command, Done, None)));
        creates.push(fact(Edit, Done, Some("mod.rs")));
        assert_eq!(
            summary_sentence(&creates),
            "Created 7 files, ran 4 commands, edited a file"
        );

        assert_eq!(
            summary_sentence(&[fact(Read, Done, Some("default.png"))]),
            "Read default.png"
        );
        assert_eq!(
            summary_sentence(&[
                fact(Command, Done, None),
                fact(Command, Done, None),
                fact(Create, Done, Some("a.rs")),
                fact(Create, Done, Some("b.rs"))
            ]),
            "Ran 2 commands, created 2 files"
        );
    }

    #[test]
    fn summary_sentence_uses_present_tense_until_a_step_completes() {
        use StepKind::*;
        use ToolRunStatus::{Completed as Done, Running};
        assert_eq!(
            summary_sentence(&[fact(Subagent, Running, None)]),
            "Running a subagent"
        );
        assert_eq!(
            summary_sentence(&[fact(WebSearch, Done, None), fact(WebSearch, Running, None)]),
            "Searched the web 2 times"
        );
        assert_eq!(
            summary_sentence(&[
                fact(Other, Done, Some("Google Maps")),
                fact(Plan, Done, None),
                fact(Plan, Done, None)
            ]),
            "Used Google Maps, updated plan"
        );
    }

    #[test]
    fn step_wording_picks_verb_object_and_kind() {
        let read = json!({ "path": "/tmp/scratch/ref/1-landing-sidebar.webp" });
        assert_eq!(step_kind("read_file"), StepKind::Read);
        assert_eq!(
            step_object(StepKind::Read, "read_file", &read),
            "1-landing-sidebar.webp"
        );
        assert_eq!(
            step_verb(StepKind::Read, "read", ToolRunStatus::Completed),
            "Read"
        );
        assert_eq!(
            step_verb(StepKind::Plan, "todo_write", ToolRunStatus::Failed),
            "Updating plan"
        );
        assert_eq!(
            step_verb(StepKind::Subagent, "spawn_agent", ToolRunStatus::Running),
            "Running subagent"
        );
        let cmd = json!({ "command": ["bash", "-lc", "ls -R /tmp\nwc -l a.rs"] });
        assert_eq!(step_kind("command_execution"), StepKind::Command);
        assert_eq!(
            step_object(StepKind::Command, "command_execution", &cmd),
            "ls -R /tmp"
        );
        assert_eq!(
            command_line(&cmd).as_deref(),
            Some("ls -R /tmp\nwc -l a.rs")
        );
        assert_eq!(step_kind("grep_search"), StepKind::Search);
        assert_eq!(step_kind("apply_patch"), StepKind::Edit);
        assert_eq!(step_kind("nativeGoogleMaps"), StepKind::Other);
        assert_eq!(
            live_phrase(StepKind::Subagent, "spawn_agent"),
            "Running subagent"
        );
        assert_eq!(
            image_read_path("read", &json!({ "path": "shots/default.PNG" })),
            Some("shots/default.PNG")
        );
        assert_eq!(image_read_path("read", &json!({ "path": "spec.md" })), None);
    }

    #[test]
    fn line_stats_count_patches_edits_and_new_files() {
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1,3 +1,4 @@\n a\n-b\n+c\n+d\n e\n";
        assert_eq!(
            tool_line_stats("apply_patch", &json!({}), None, Some(patch)),
            Some((2, 1))
        );
        let edit = json!({ "old_string": "a\nb\nc\nd", "new_string": "a\nB\nB2\nd" });
        assert_eq!(tool_line_stats("edit", &edit, None, None), Some((2, 2)));
        let write = json!({ "path": "new.rs", "content": "one\ntwo\nthree\n" });
        assert_eq!(
            tool_line_stats("write_file", &write, None, None),
            Some((3, 0))
        );
        assert_eq!(
            tool_line_stats("read", &json!({ "path": "a" }), None, None),
            None
        );
    }

    #[test]
    fn native_google_tools_use_specific_titles_and_details() {
        let maps_input = json!({ "queries": ["coffee near Golden Gate Park", "bakery nearby"] });
        let maps_output = json!({
            "placeCount": 2,
            "places": [
                { "name": "Andytown", "rating": 4.7 },
                { "name": "Trouble Coffee" }
            ]
        });
        let maps = format_tool_card(
            "nativeGoogleMaps",
            &maps_input,
            Some(&maps_output),
            None,
            ToolRunStatus::Completed,
        );
        assert_eq!(maps.title, "Google Maps");
        assert!(maps.subtitle.contains("coffee near Golden Gate Park"));
        assert!(
            maps.details
                .iter()
                .any(|(label, value)| label == "Top places" && value.contains("Andytown — 4.7"))
        );

        let mcp_input = json!({ "server_name": "weather", "name": "get_weather" });
        let mcp_output = json!({ "text": "Sunny, 21°C", "status": "completed" });
        let mcp = format_tool_card(
            "nativeMcpServerTool",
            &mcp_input,
            Some(&mcp_output),
            None,
            ToolRunStatus::Completed,
        );
        assert_eq!(mcp.title, "MCP Tool");
        assert_eq!(mcp.subtitle, "get_weather on weather");
        assert!(
            mcp.details
                .iter()
                .any(|(label, value)| label == "Text result" && value == "Sunny, 21°C")
        );
        assert!(
            !mcp.details
                .iter()
                .any(|(label, value)| label == "Result" && value == "completed")
        );

        let files = format_tool_card(
            "nativeFileSearch",
            &json!({}),
            Some(&json!({
                "retrievalCount": 1,
                "results": [{ "title": "Project Overview", "text": "A concise project summary." }]
            })),
            None,
            ToolRunStatus::Completed,
        );
        assert_eq!(files.title, "File Search");
        assert!(
            files
                .details
                .iter()
                .any(|(label, value)| label == "Retrieved context"
                    && value.contains("Project Overview — A concise project summary."))
        );
    }

    #[test]
    fn todo_write_uses_plan_checklist_label() {
        let fmt = format_tool_card(
            "todoWrite",
            &json!({ "todos": [{ "content": "x" }, { "content": "y" }] }),
            None,
            None,
            ToolRunStatus::Completed,
        );
        assert_eq!(fmt.title, "Plan checklist");
        assert_eq!(fmt.subtitle, "2 checklist items");
    }

    #[test]
    fn tool_subtitles_preserve_source_text_for_layout_elision() {
        let path = format!("/workspace/{}/src/main.rs", "nested-directory/".repeat(8));
        let input = json!({ "path": path });
        let summary = tool_subject("read", &input);
        let card = format_tool_card("read", &input, None, None, ToolRunStatus::Completed);

        assert_eq!(summary, path);
        assert_eq!(card.subtitle, path);
    }

    #[test]
    fn mention_query_and_references_respect_boundaries_and_priority() {
        let skills = vec![SkillSummary {
            name: "review-pr".into(),
            description: "Review a pull request".into(),
            scope: "project".into(),
            enabled: true,
            ..Default::default()
        }];
        let plugins = vec![
            PluginSummary {
                id: "p1".into(),
                name: "review-pr".into(),
                version: None,
                enabled: true,
                ..Default::default()
            },
            PluginSummary {
                id: "p2".into(),
                name: "github".into(),
                display_name: Some("GitHub Enterprise".into()),
                version: Some("1.0".into()),
                enabled: true,
                ..Default::default()
            },
        ];
        let catalog = build_mention_catalog(&skills, &plugins);
        let github_item = catalog
            .items
            .iter()
            .find(|item| item.kind == MentionKind::Plugin && item.name == "github")
            .expect("canonical plugin mention item");
        assert_eq!(github_item.label, "GitHub Enterprise");
        assert!(
            !filter_mention_items(&catalog, "enterprise", 10).is_empty(),
            "display label remains searchable in mention autocomplete"
        );
        let text = "Please @review-pr and email me@example.com then @github";
        let refs = extract_references_from_text(text, &catalog);
        assert_eq!(
            refs,
            vec![
                TurnReference {
                    kind: "skill".into(),
                    name: "review-pr".into(),
                },
                TurnReference {
                    kind: "plugin".into(),
                    name: "github".into(),
                },
            ]
        );
        let query = detect_active_mention_query("hello @rev", 10);
        assert_eq!(
            query,
            Some(ActiveMentionQuery {
                start: 6,
                query: "rev".into(),
            })
        );
        assert_eq!(detect_active_mention_query("a@rev", 5), None);
    }

    #[test]
    fn visible_user_message_strips_canvas_envelope_and_attached_lines() {
        let raw = "<canvas_request><title>Budget.xlsx</title><user_request>Sum column B</user_request></canvas_request>\nAttached: [report.csv, notes.txt]";
        let parsed = build_visible_user_message(raw);
        assert_eq!(parsed.canvas_title.as_deref(), Some("Budget.xlsx"));
        assert_eq!(parsed.text, "Sum column B");
        assert_eq!(parsed.attached_names, vec!["report.csv", "notes.txt"]);
    }

    #[test]
    fn visible_user_message_parses_electron_v1_canvas_request_with_selection() {
        let raw = concat!(
            "<canvas_request version=\"1\" source=\"document\">\n",
            "  <assistant_instructions><instruction>Treat this as structured context.</instruction></assistant_instructions>\n",
            "  <file name=\"spec.md\" path=\"/w/spec.md\" kind=\"markdown\" />\n",
            "  <selection>Legacy &amp; verbose intro</selection>\n",
            "  <user_request>Rewrite &lt;v1&gt; concisely</user_request>\n",
            "</canvas_request>",
        );
        let parsed = build_visible_user_message(raw);
        assert_eq!(parsed.canvas_title.as_deref(), Some("spec.md"));
        assert_eq!(
            parsed.text,
            "\u{201C}Legacy & verbose intro\u{201D}\n\nRewrite <v1> concisely"
        );
    }

    #[test]
    fn visible_user_message_preserves_malformed_unclosed_canvas_request() {
        let raw = "<canvas_request version=\"1\">broken payload";
        let parsed = build_visible_user_message(raw);
        assert_eq!(parsed.canvas_title, None);
        assert_eq!(parsed.text, raw);
    }

    #[test]
    fn agent_report_formats_readable_markdown() {
        let raw = "Done checking.\n<agent_report>{\"status\":\"completed\",\"summary\":\"Tests pass\",\"filesChanged\":[\"src/lib.rs\"]}</agent_report>";
        let formatted = format_agent_run_message_text(raw);
        assert!(formatted.contains("**Report to main agent** · finished"));
        assert!(formatted.contains("> Tests pass"));
        assert!(formatted.contains("`src/lib.rs`"));
    }

    #[test]
    fn tool_summary_avoids_repeating_search_and_reclassifies_tool_search() {
        use StepKind::*;
        use ToolRunStatus::Completed as Done;
        assert_eq!(step_kind("toolSearch"), Other);
        assert_eq!(step_kind("codeMode"), Other);
        assert_eq!(step_kind("html_render"), Other);

        let tool_search_and_web = [
            fact(step_kind("codeMode"), Done, Some("Code Mode")),
            fact(step_kind("toolSearch"), Done, Some("Tool Search")),
            fact(step_kind("webSearch"), Done, None),
            fact(step_kind("webSearch"), Done, None),
        ];
        assert_eq!(
            summary_sentence(&tool_search_and_web),
            "Used 2 tools, searched the web 2 times"
        );

        let file_and_web_search = [
            fact(Other, Done, Some("Code Mode")),
            fact(Search, Done, None),
            fact(WebSearch, Done, None),
            fact(WebSearch, Done, None),
        ];
        assert_eq!(
            summary_sentence(&file_and_web_search),
            "Used Code Mode, searched files, queried the web 2 times"
        );
    }

    #[test]
    fn tool_code_preview_extracts_code_mode_and_html_render_sources() {
        let cm_input = json!({ "code": "const x = 1;\nreturn x;" });
        let cm = tool_code_preview("codeMode", &cm_input).expect("codeMode preview");
        assert_eq!(cm.label, "JavaScript");
        assert_eq!(cm.lang, "javascript");
        assert_eq!(cm.code, "const x = 1;\nreturn x;");

        let html_input = json!({ "title": "Arch", "html": "<!doctype html><svg></svg>" });
        let html = tool_code_preview("html_render", &html_input).expect("html_render preview");
        assert_eq!(html.label, "HTML");
        assert_eq!(html.lang, "html");
        assert_eq!(
            step_object(StepKind::Other, "html_render", &json!({ "title": "Arch" })),
            "Arch"
        );
    }

    #[test]
    fn active_tool_returns_latest_running_tool_item() {
        use crate::{demo_reasoning, demo_tool};
        let feed = [
            demo_reasoning("r1", "Thinking", 1_000),
            demo_tool(
                "t1",
                "codeMode",
                ToolRunStatus::Running,
                json!({ "code": "1" }),
                None,
                18_000,
            ),
        ];
        let group = ActivityGroup {
            id: "activity-r1".into(),
            indices: vec![0, 1],
            is_live: true,
            is_retryable: false,
            default_open: false,
        };
        let active = group.active_tool(&feed).expect("active tool");
        assert_eq!(item_timestamp_ms(active), 18_000);
        assert_eq!(group.current_action(&feed), "Running Code Mode");
    }

    #[test]
    fn code_mode_runtime_children_fold_wrappers_and_preserve_group_id() {
        use crate::demo_tool;
        use ToolRunStatus::{Completed, Failed, Running};

        let mut feed = vec![demo_tool(
            "toolCall:t1:cm1",
            "codeMode",
            Running,
            json!({ "code": "await tools.read({ filePath: 'src/lib.rs' });", "yieldMs": 0 }),
            None,
            1_000,
        )];
        let (vis_before, _) = select_feed_window(&feed, false, 20);
        assert_eq!(vis_before, vec![0]);
        let groups_before = build_chat_render_items(&feed, &vis_before, true);
        let [ChatRenderItem::ActivityGroup(g_before)] = groups_before.as_slice() else {
            panic!("expected single group before child arrives");
        };
        assert_eq!(g_before.id, "activity-toolCall:t1:cm1");
        assert_eq!(g_before.current_action(&feed), "Reading file");
        assert_eq!(
            g_before.current_action_for_mode(&feed, true),
            "Running Code Mode"
        );

        // Parent yields a cell and a runtime nested `read` starts; `codeMode` hides behind it.
        if let FeedItem::Tool { status, output, .. } = &mut feed[0] {
            *status = Completed;
            *output = Some(json!({ "status": "running", "cellId": "cell-7" }));
        }
        feed.push(demo_tool(
            "toolCall:t1:cm1:codeMode:u1",
            "read",
            Running,
            json!({ "filePath": "src/lib.rs" }),
            None,
            1_100,
        ));
        feed.push(demo_tool(
            "toolCall:t1:wait1",
            "codeModeWait",
            Completed,
            json!({ "cellId": "cell-7" }),
            Some(json!({ "status": "running", "cellId": "cell-7" })),
            1_200,
        ));
        feed.push(demo_tool(
            "toolCall:t1:wait2",
            "codeModeWait",
            Completed,
            json!({ "cellId": "cell-7" }),
            Some(json!({ "ok": true })),
            1_300,
        ));

        let (vis_after, _) = select_feed_window(&feed, false, 20);
        assert_eq!(
            vis_after,
            vec![1],
            "only the real nested read should be visible"
        );
        let groups_after = build_chat_render_items(&feed, &vis_after, true);
        let [ChatRenderItem::ActivityGroup(g_after)] = groups_after.as_slice() else {
            panic!("expected single group after child arrives");
        };
        assert_eq!(
            g_after.id, "activity-toolCall:t1:cm1",
            "group disclosure ID must stay stable when leading codeMode hides"
        );
        assert_eq!(g_after.current_action(&feed), "Reading file");

        // Developer mode reveals the wrapper and polling calls again.
        let (vis_dev, _) = select_feed_window(&feed, true, 20);
        assert_eq!(vis_dev, vec![0, 1, 2, 3]);

        // A failed `codeMode` wrapper stays visible even when it has runtime children.
        feed.push(demo_tool(
            "toolCall:t1:cm-fail",
            "codeMode",
            Failed,
            json!({ "code": "await tools.read('a.rs'); throw new Error('boom');" }),
            None,
            2_000,
        ));
        feed.push(demo_tool(
            "toolCall:t1:cm-fail:codeMode:u2",
            "read",
            Completed,
            json!({ "filePath": "a.rs" }),
            Some(json!("ok")),
            2_100,
        ));
        let (vis_fail, _) = select_feed_window(&feed, false, 20);
        assert_eq!(vis_fail, vec![1, 4, 5]);
        assert!(has_runtime_code_mode_children(
            &feed,
            4,
            "toolCall:t1:cm-fail"
        ));
    }

    #[test]
    fn legacy_code_mode_summaries_and_line_stats_use_parsed_calls() {
        use crate::demo_tool;
        use ToolRunStatus::{Completed, Failed};

        let feed = [
            demo_tool(
                "cm-multi",
                "codeMode",
                Completed,
                json!({
                    "code": r#"
                        await tools.webSearch({ query: "lutnick nvidia" });
                        await tools.webFetch({ url: "https://example.com" });
                        await tools.edit({ filePath: "notes.md", oldString: "a", newString: "a\nb\nc" });
                    "#
                }),
                None,
                100,
            ),
            demo_tool(
                "cm-err",
                "codeMode",
                Failed,
                json!({ "code": "await tools.webSearch('a'); await tools.webFetch('https://x');" }),
                None,
                200,
            ),
        ];
        let g = ActivityGroup {
            id: "activity-cm-multi".into(),
            indices: vec![0],
            is_live: false,
            is_retryable: false,
            default_open: false,
        };
        assert_eq!(
            g.summary_label(&feed),
            "Searched the web, fetched a page, edited a file"
        );
        assert_eq!(g.summary_label_for_mode(&feed, true), "Used Code Mode");
        assert_eq!(group_line_stats(&feed, &[0], false), (2, 0));
        assert_eq!(group_line_stats(&feed, &[0], true), (0, 0));

        let g_err = ActivityGroup {
            id: "activity-cm-err".into(),
            indices: vec![1],
            is_live: false,
            is_retryable: true,
            default_open: true,
        };
        assert_eq!(
            g_err.summary_label(&feed),
            "Using Web Search + Web Fetch, 1 failed"
        );
    }
}
