//! Pending `ask_user`, command execution approval, and file change approval cards.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::LazyLock;

use cowork_protocol::{JsonRpcLiteId, ServerRequestReceiptResponse};
use rune::{
    Cursor, Direction, El, Key, ScrollSpec, TextEdit, TextStyle, Tx, col, icon, row, spacer, text,
    text_input,
};
use rune_kit::{ControlSize, Kit};
use serde_json::Value;

use crate::actions::{Action, ChatAction};
use crate::state::{AppState, ChatInteraction};
use crate::theme::{ThemeTokens, layout};
use crate::views::base;
use crate::views::base::{Tone, status_badge};

use super::icons;
use super::model::{ASK_SKIP_TOKEN, approval_risk_label, truncate_text};

const ASK_QUESTION_FALLBACK: &str = "The agent needs your input.";
static EMPTY_ASK_EDIT: LazyLock<TextEdit> = LazyLock::new(TextEdit::default);

thread_local! {
    static ASK_SPEC_CACHE: RefCell<HashMap<(String, u64), Rc<AskPromptSpec>>> = RefCell::new(HashMap::new());
}

fn cached_ask_prompt_spec(req_key: &str, raw_questions: &Value) -> Rc<AskPromptSpec> {
    let mut h = DefaultHasher::new();
    raw_questions.hash(&mut h);
    let key = (req_key.to_string(), h.finish());
    ASK_SPEC_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(hit) = map.get(&key) {
            return Rc::clone(hit);
        }
        let parsed = Rc::new(parse_ask_prompt_spec(raw_questions));
        if map.len() >= 16 {
            map.clear();
        }
        map.insert(key, Rc::clone(&parsed));
        parsed
    })
}

/// Normalized option inside an interactive `ask` prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskOptionSpec {
    pub label: String,
    pub description: Option<String>,
}

/// Normalized single question step inside a `ChatInteraction::UserInput`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskQuestionSpec {
    pub id: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<AskOptionSpec>,
    pub multi_select: bool,
    pub is_secret: bool,
}

/// Parsed structure covering both canonical single-question `ask` payloads and structured
/// multi-question arrays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskPromptSpec {
    pub is_multi_structured: bool,
    pub questions: Vec<AskQuestionSpec>,
}

/// Parses raw `ChatInteraction::UserInput.questions` into normalized steps without failing on
/// partial or `Null` payloads.
pub fn parse_ask_prompt_spec(raw: &Value) -> AskPromptSpec {
    if let Some(arr) = raw
        .get("questions")
        .and_then(Value::as_array)
        .or_else(|| raw.as_array())
    {
        let parsed: Vec<AskQuestionSpec> = arr
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| parse_question_object(entry, idx))
            .collect();
        if !parsed.is_empty() {
            return AskPromptSpec {
                is_multi_structured: true,
                questions: parsed,
            };
        }
    }

    if let Some(single) = parse_question_object(raw, 0) {
        return AskPromptSpec {
            is_multi_structured: false,
            questions: vec![single],
        };
    }

    let text_fallback = raw
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_text(s, 480))
        .unwrap_or_else(|| ASK_QUESTION_FALLBACK.to_string());

    AskPromptSpec {
        is_multi_structured: false,
        questions: vec![AskQuestionSpec {
            id: "q0".to_string(),
            header: None,
            question: text_fallback,
            options: Vec::new(),
            multi_select: false,
            is_secret: false,
        }],
    }
}

fn parse_question_object(val: &Value, idx: usize) -> Option<AskQuestionSpec> {
    let obj = val.as_object()?;
    let question_raw = obj
        .get("question")
        .or_else(|| obj.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let question = question_raw
        .map(|s| truncate_text(s, 480))
        .unwrap_or_else(|| ASK_QUESTION_FALLBACK.to_string());

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("q{idx}"));

    let header = obj
        .get("header")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let multi_select = obj
        .get("multiSelect")
        .or_else(|| obj.get("multi_select"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let is_secret = obj
        .get("isSecret")
        .or_else(|| obj.get("is_secret"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut options = Vec::new();
    if let Some(arr) = obj.get("options").and_then(Value::as_array) {
        for opt in arr {
            if let Some(lbl) = opt.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                options.push(AskOptionSpec {
                    label: lbl.to_string(),
                    description: None,
                });
            } else if let Some(o) = opt.as_object()
                && let Some(lbl) = o
                    .get("label")
                    .or_else(|| o.get("value"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let description = o
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                options.push(AskOptionSpec {
                    label: lbl.to_string(),
                    description,
                });
            }
        }
    }

    if question_raw.is_none() && options.is_empty() {
        return None;
    }

    Some(AskQuestionSpec {
        id,
        header,
        question,
        options,
        multi_select,
        is_secret,
    })
}

/// The element key of `interaction`'s card, which the feed also uses as the card's row key.
pub(super) fn interaction_card_key(interaction: &ChatInteraction) -> String {
    let (ChatInteraction::CommandApproval {
        request_id,
        item_id,
        ..
    }
    | ChatInteraction::FileChangeApproval {
        request_id,
        item_id,
        ..
    }
    | ChatInteraction::UserInput {
        request_id,
        item_id,
        ..
    }) = interaction;
    card_key(&request_id_key(request_id), item_id)
}

fn card_key(req_key: &str, item_id: &str) -> String {
    format!("interaction:{req_key}:{item_id}")
}

fn request_id_key(id: &JsonRpcLiteId) -> String {
    match id {
        JsonRpcLiteId::String(s) => s.clone(),
        JsonRpcLiteId::Number(n) => n.to_string(),
    }
}

/// Renders one pending server interaction card (`CommandApproval`, `FileChangeApproval`, or `UserInput`).
#[allow(clippy::too_many_arguments)]
pub fn build_interaction_card(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    workspace_id: Option<&str>,
    thread_id: &str,
    interaction: &ChatInteraction,
    position: usize,
    total: usize,
    interaction_errors: &HashMap<String, String>,
) -> El {
    let ws_id = workspace_id.unwrap_or_default().to_string();
    let motion = s.motion_tokens();
    let card = match interaction {
        ChatInteraction::CommandApproval {
            request_id,
            item_id,
            command,
            cwd,
            reason,
            risk_code,
            title,
            detail,
            dangerous,
        } => build_command_approval_card(
            k,
            t,
            ws_id,
            thread_id.to_string(),
            request_id,
            item_id,
            title.as_deref().zip(detail.as_deref()),
            command.as_deref(),
            cwd.as_deref(),
            reason.as_deref(),
            risk_code.as_deref(),
            *dangerous,
            position,
            total,
            lookup_interaction_error(interaction_errors, request_id, item_id),
        ),
        ChatInteraction::FileChangeApproval {
            request_id,
            item_id,
            path,
            reason,
        } => build_file_approval_card(
            k,
            t,
            ws_id,
            thread_id.to_string(),
            request_id,
            item_id,
            path.as_deref(),
            reason.as_deref(),
            position,
            total,
            lookup_interaction_error(interaction_errors, request_id, item_id),
        ),
        ChatInteraction::UserInput {
            request_id,
            item_id,
            questions,
        } => build_user_input_card(
            s,
            k,
            t,
            ws_id,
            thread_id.to_string(),
            request_id,
            item_id,
            questions,
            position,
            total,
            lookup_interaction_error(interaction_errors, request_id, item_id),
        ),
    };
    card.transition(motion.inline_card_transition())
        .motion_intent(rune::MotionIntent::NONE)
}

fn lookup_interaction_error<'a>(
    errors: &'a HashMap<String, String>,
    request_id: &JsonRpcLiteId,
    item_id: &str,
) -> Option<&'a str> {
    let req_key = request_id_key(request_id);
    errors
        .get(&req_key)
        .or_else(|| errors.get(item_id))
        .map(String::as_str)
}

fn command_approval_title_and_badge(
    sandbox: bool,
    dangerous: bool,
    risk_code: Option<&str>,
) -> (String, String, Tone) {
    if sandbox {
        return (
            "Re-run outside sandbox?".to_string(),
            "Full access".to_string(),
            Tone::Danger,
        );
    }
    if dangerous {
        return (
            "Run potentially dangerous command?".to_string(),
            "High risk".to_string(),
            Tone::Danger,
        );
    }
    if let Some(code) = risk_code.map(str::trim).filter(|c| !c.is_empty()) {
        match code.to_ascii_lowercase().as_str() {
            "low" => (
                "Run command".to_string(),
                "Low risk".to_string(),
                Tone::Warning,
            ),
            "medium" => (
                "Run command".to_string(),
                "Medium risk".to_string(),
                Tone::Warning,
            ),
            "high" | "critical" => (
                "Run command".to_string(),
                "High risk".to_string(),
                Tone::Danger,
            ),
            _ => (
                approval_risk_label(code),
                "Approval needed".to_string(),
                Tone::Warning,
            ),
        }
    } else {
        (
            "Run command".to_string(),
            "Approval needed".to_string(),
            Tone::Warning,
        )
    }
}

/// Max width of an approval / question card in the feed.
const INTERACTION_CARD_MAX_WIDTH: f32 = 768.0;

/// Frames an approval or question body as an outlined content card (hairline edge, `RADIUS_LG`).
fn build_elevated_interaction_card(key: String, t: &ThemeTokens, body: El) -> El {
    base::content_card(
        t,
        col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .max_w(INTERACTION_CARD_MAX_WIDTH)
            .child(body),
    )
}

/// The padded body column inside an interaction card.
fn interaction_body() -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(layout::ROW_GAP)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD + 1.0)
}

/// "2 of 3" when several requests are queued.
fn position_label(t: &ThemeTokens, position: usize, total: usize) -> El {
    text(format!("{position} of {total}"))
        .font(t.ui_small)
        .color(t.text_muted)
}

fn approval_header(
    k: &Kit,
    t: &ThemeTokens,
    title: impl Into<String>,
    risk: impl Into<String>,
    tone: Tone,
    position: usize,
    total: usize,
) -> El {
    let title = row()
        .items_center()
        .shrink()
        .gap(layout::SPACE_SM)
        .child(
            icon(&icons::SHIELD_ALERT, layout::ICON_SM)
                .color(tone.ink(t))
                .a11y_hidden(),
        )
        .child(
            text(title.into())
                .font(k.ty.ui_medium)
                .color(t.text_base)
                .shrink()
                .wrap_anywhere(),
        );
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(layout::SPACE_SM)
        .child(title)
        .child(status_badge(k, t, risk, tone));
    if total > 1 {
        header = header
            .child(spacer())
            .child(position_label(t, position, total));
    }
    header
}

fn approval_footer(t: &ThemeTokens, reason: Option<String>) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(layout::ROW_GAP)
        .children(reason.filter(|r| !r.trim().is_empty()).map(|r| {
            text(r)
                .font(t.body)
                .color(t.text_muted)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(156.0)
        }))
}

fn approval_buttons() -> El {
    row()
        .items_center()
        .justify_end()
        .gap(6.0)
        .flex_wrap()
        .shrink()
}

#[allow(clippy::too_many_arguments)]
fn build_command_approval_card(
    k: &Kit,
    t: &ThemeTokens,
    workspace_id: String,
    thread_id: String,
    request_id: &JsonRpcLiteId,
    item_id: &str,
    // The heading and what it means, for something that is no command of a shell.
    about: Option<(&str, &str)>,
    command: Option<&str>,
    cwd: Option<&str>,
    reason: Option<&str>,
    risk_code: Option<&str>,
    dangerous_flag: bool,
    position: usize,
    total: usize,
    error_msg: Option<&str>,
) -> El {
    let req_key = request_id_key(request_id);
    let sandbox = risk_code.is_some_and(|r| r.contains("sandbox"))
        || reason.is_some_and(|r| r.to_ascii_lowercase().contains("sandbox"));
    let dangerous = dangerous_flag
        || risk_code.is_some_and(|r| r.to_ascii_lowercase().contains("dangerous"))
        || reason.is_some_and(|r| r.to_ascii_lowercase().contains("dangerous"));

    let (heading, badge, tone) = match about {
        Some((title, _)) => (
            title.to_owned(),
            "Approval needed".to_owned(),
            Tone::Warning,
        ),
        None => command_approval_title_and_badge(sandbox, dangerous, risk_code),
    };
    // The heading says already why this is asked.
    let reason = reason.filter(|_| about.is_none());
    let mut body =
        interaction_body().child(approval_header(k, t, heading, badge, tone, position, total));
    if let Some(dir) = cwd.filter(|c| !c.trim().is_empty()) {
        body = body.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(layout::SPACE_SM)
                .items_start()
                .child(
                    icon(&icons::FOLDER, layout::ICON_SM)
                        .color(t.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(dir.to_string())
                        .dir(Direction::Ltr)
                        .font(k.ty.mono)
                        .color(t.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                ),
        );
    }
    if let Some(cmd) = command.filter(|c| !c.trim().is_empty()) {
        body = body.child(build_code_preview_box(
            t,
            format!("cmd-preview:{req_key}:{item_id}"),
            cmd,
            k.ty.mono,
            9.0,
            about.is_none(),
        ));
    }
    if let Some((_, detail)) = about {
        body = body.child(if detail.contains('\n') {
            // Such as the new code of a macro.
            let key = format!("cmd-detail:{req_key}:{item_id}");
            build_code_preview_box(t, key, detail, k.ty.mono, 9.0, false)
        } else {
            text(detail.to_owned())
                .font(t.body)
                .color(t.text_muted)
                .wrap_anywhere()
                .w_full()
        });
    }

    if let Some(err) = error_msg {
        body = body.child(build_error_strip(k, t, err));
    }

    let id_deny = request_id.clone();
    let ws_deny = workspace_id.clone();
    let tid_deny = thread_id.clone();

    let id_allow = request_id.clone();
    let ws_allow = workspace_id;
    let tid_allow = thread_id;

    let footer = approval_footer(t, reason.map(str::to_owned)).child(
        approval_buttons()
            .child(
                base::secondary_button(if sandbox { "Keep blocked" } else { "Deny" })
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
                            workspace_id: ws_deny.clone(),
                            thread_id: tid_deny.clone(),
                            id: id_deny.clone(),
                            response: ServerRequestReceiptResponse::Approval { approved: false },
                        }));
                    })
                    .build(k)
                    .key(format!("deny:{req_key}")),
            )
            .child(
                if sandbox || dangerous {
                    base::danger_button(if sandbox {
                        "Run with full access"
                    } else {
                        "Approve"
                    })
                } else {
                    base::primary_button("Approve")
                }
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
                        workspace_id: ws_allow.clone(),
                        thread_id: tid_allow.clone(),
                        id: id_allow.clone(),
                        response: ServerRequestReceiptResponse::Approval { approved: true },
                    }));
                })
                .build(k)
                .key(format!("approve:{req_key}")),
            ),
    );

    body = body.child(footer);
    build_elevated_interaction_card(card_key(&req_key, item_id), t, body)
}

#[allow(clippy::too_many_arguments)]
fn build_file_approval_card(
    k: &Kit,
    t: &ThemeTokens,
    workspace_id: String,
    thread_id: String,
    request_id: &JsonRpcLiteId,
    item_id: &str,
    path: Option<&str>,
    reason: Option<&str>,
    position: usize,
    total: usize,
    error_msg: Option<&str>,
) -> El {
    let req_key = request_id_key(request_id);
    let mut body = interaction_body().child(approval_header(
        k,
        t,
        "Allow file access",
        "Outside workspace",
        Tone::Warning,
        position,
        total,
    ));
    if let Some(p) = path.filter(|v| !v.trim().is_empty()) {
        body = body.child(build_code_preview_box(
            t,
            format!("file-preview:{req_key}:{item_id}"),
            p,
            k.ty.mono,
            8.0,
            false,
        ));
    }

    if let Some(err) = error_msg {
        body = body.child(build_error_strip(k, t, err));
    }

    let id_deny = request_id.clone();
    let ws_deny = workspace_id.clone();
    let tid_deny = thread_id.clone();

    let id_allow = request_id.clone();
    let ws_allow = workspace_id;
    let tid_allow = thread_id;

    let footer = approval_footer(t, reason.map(approval_risk_label)).child(
        approval_buttons()
            .child(
                base::secondary_button("Deny")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
                            workspace_id: ws_deny.clone(),
                            thread_id: tid_deny.clone(),
                            id: id_deny.clone(),
                            response: ServerRequestReceiptResponse::Approval { approved: false },
                        }));
                    })
                    .build(k)
                    .key(format!("file-deny:{req_key}")),
            )
            .child(
                base::primary_button("Approve")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
                            workspace_id: ws_allow.clone(),
                            thread_id: tid_allow.clone(),
                            id: id_allow.clone(),
                            response: ServerRequestReceiptResponse::Approval { approved: true },
                        }));
                    })
                    .build(k)
                    .key(format!("file-allow:{req_key}")),
            ),
    );

    body = body.child(footer);
    build_elevated_interaction_card(card_key(&req_key, item_id), t, body)
}

#[allow(clippy::too_many_arguments)]
fn build_user_input_card(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    workspace_id: String,
    thread_id: String,
    request_id: &JsonRpcLiteId,
    item_id: &str,
    raw_questions: &Value,
    position: usize,
    total: usize,
    error_msg: Option<&str>,
) -> El {
    let req_key = request_id_key(request_id);
    let spec = cached_ask_prompt_spec(&req_key, raw_questions);
    let step_count = spec.questions.len().max(1);
    let active_step = s
        .chat_ui
        .ask_active_question_idx
        .get(&req_key)
        .copied()
        .unwrap_or(0)
        .min(step_count - 1);
    let q = &spec.questions[active_step];
    let q_state_key = format!("{req_key}:{}", q.id);

    let card_el_key = card_key(&req_key, item_id);
    let mut card = interaction_body();

    let badge_text = if step_count > 1 {
        format!("Question {} of {step_count}", active_step + 1)
    } else {
        "Needs input".to_string()
    };
    card = card.child(build_card_header(
        k,
        t,
        &badge_text,
        Tone::Accent,
        &icons::MESSAGE_SQUARE,
        position,
        total,
    ));

    if let Some(h) = &q.header {
        card = card.child(
            text(h.clone())
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap_anywhere(),
        );
    }

    card = card.child(
        text(q.question.clone())
            .font(k.ty.body_medium)
            .color(t.text_base)
            .wrap_anywhere()
            .w_full(),
    );

    let selected = s
        .chat_ui
        .ask_selected_options
        .get(&q_state_key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if !q.options.is_empty() {
        let mut opts_col = col().w_full().gap(layout::SPACE_XS);
        for (o_idx, opt) in q.options.iter().enumerate() {
            let is_selected = selected.iter().any(|sel| sel == &opt.label);
            let opt_label = opt.label.clone();
            let q_key_cb = q_state_key.clone();
            let is_single_immediate = !spec.is_multi_structured && !q.multi_select;
            let ws_imm = workspace_id.clone();
            let tid_imm = thread_id.clone();
            let id_imm = request_id.clone();
            let multi_select = q.multi_select;
            let multi_structured = spec.is_multi_structured;
            let req_for_step = req_key.clone();
            let next_step = active_step + 1;

            let mut opt_row = row()
                .key(format!("ask-opt:{q_state_key}:{o_idx}"))
                .w_full()
                .items_center()
                .gap(layout::ROW_GAP)
                .px(layout::ROW_PX + 2.0)
                .py(layout::SPACE_SM)
                .radius(layout::RADIUS_MD)
                // Neutral washes, never the accent: soft fill at rest, pressed wash + check
                // when picked.
                .fill(if is_selected { t.pressed } else { t.fill_soft })
                .cursor(Cursor::Pointer)
                .role("button")
                .label(opt_label.clone())
                .on_press(move |s: &mut AppState| {
                    prune_resolved_ask_state(s);
                    if is_single_immediate {
                        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
                            workspace_id: ws_imm.clone(),
                            thread_id: tid_imm.clone(),
                            id: id_imm.clone(),
                            response: ServerRequestReceiptResponse::Ask {
                                answer: opt_label.clone(),
                            },
                        }));
                        return;
                    }

                    let entry = s
                        .chat_ui
                        .ask_selected_options
                        .entry(q_key_cb.clone())
                        .or_default();
                    if multi_select {
                        if let Some(pos) = entry.iter().position(|x| x == &opt_label) {
                            entry.remove(pos);
                        } else {
                            entry.push(opt_label.clone());
                        }
                    } else {
                        entry.clear();
                        entry.push(opt_label.clone());
                        if multi_structured && next_step < step_count {
                            s.chat_ui
                                .ask_active_question_idx
                                .insert(req_for_step.clone(), next_step);
                        }
                    }
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(opt.label.clone())
                                .font(t.body)
                                .color(t.text_base)
                                .wrap_anywhere()
                                .w_full(),
                        )
                        .children(opt.description.as_ref().map(|d| {
                            text(d.clone())
                                .font(t.ui_small)
                                .color(t.text_muted)
                                .wrap_anywhere()
                                .w_full()
                        })),
                );
            if is_selected {
                opt_row = opt_row.child(
                    icon(&base::icons::CHECK, layout::ICON_SM)
                        .color(t.text_base)
                        .a11y_hidden(),
                );
            }
            // Hover becomes a press while held, and the option is reachable with Tab and a focus ring.
            opt_row = k.interactive_with(opt_row.focusable(true), t.hover, t.pressed);
            opts_col = opts_col.child(opt_row);
        }
        card = card.child(opts_col);
    }

    let edit_ref = s
        .chat_ui
        .ask_text_edits
        .get(&q_state_key)
        .unwrap_or(&EMPTY_ASK_EDIT);
    let current_text = edit_ref.text.trim().to_string();
    let placeholder = if q.options.is_empty() {
        "Type your answer…"
    } else {
        "Or type a custom answer…"
    };

    let edit_change_key = q_state_key.clone();
    let req_enter = req_key.clone();
    let spec_enter = Rc::clone(&spec);
    let ws_enter = workspace_id.clone();
    let tid_enter = thread_id.clone();
    let id_enter = request_id.clone();

    let mut field = text_input(edit_ref, k.ty.ui)
        .key(format!("ask-input:{q_state_key}"))
        .label(format!("Answer {}", active_step + 1))
        .w_full()
        .placeholder(placeholder, t.text_faint)
        .caret(t.accent, t.selection_bg)
        .on_edit(move |s: &mut AppState| {
            s.chat_ui
                .ask_text_edits
                .entry(edit_change_key.clone())
                .or_default()
        })
        .on_input_key(move |s: &mut AppState, ke, _tx: &mut Tx| {
            if !ke.mods.shift && matches!(ke.key, Key::Enter) && !spec_enter.is_multi_structured {
                return dispatch_ask_submit(
                    s,
                    &req_enter,
                    &spec_enter,
                    &ws_enter,
                    &tid_enter,
                    &id_enter,
                );
            }
            false
        });
    if q.is_secret {
        field = field.secure();
    }

    // A filled field (soft wash, no border at rest, focus ring while focused).
    let input_box = row()
        .w_full()
        .min_h(layout::FIELD_HEIGHT)
        .px(layout::FIELD_PX)
        .py(6.0)
        .center_y()
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .border(
            layout::FOCUS_RING_WIDTH,
            if edit_ref.focused {
                t.focus_ring
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .child(field);
    card = card.child(input_box);

    if let Some(err) = error_msg {
        card = card.child(build_error_strip(k, t, err));
    }

    let can_submit_current = !current_text.is_empty() || !selected.is_empty();
    let mut footer = row().w_full().flex_wrap().items_center().gap(8.0).pt(2.0);

    if spec.is_multi_structured && active_step > 0 {
        let req_prev = req_key.clone();
        footer = footer.child(
            base::ghost_button("Back")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui
                        .ask_active_question_idx
                        .insert(req_prev.clone(), active_step - 1);
                })
                .build(k)
                .key(format!("ask-back:{req_key}")),
        );
    }

    footer = footer.child(spacer());

    let req_skip = req_key.clone();
    let spec_skip = Rc::clone(&spec);
    let ws_skip = workspace_id.clone();
    let tid_skip = thread_id.clone();
    let id_skip = request_id.clone();
    footer = footer.child(
        base::secondary_button("Skip")
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                dispatch_ask_skip(s, &req_skip, &spec_skip, &ws_skip, &tid_skip, &id_skip);
            })
            .build(k)
            .key(format!("ask-skip:{req_key}")),
    );

    if spec.is_multi_structured && active_step + 1 < step_count {
        let req_next = req_key.clone();
        footer = footer.child(
            base::primary_button("Next")
                .control_size(ControlSize::Small)
                .disabled(!can_submit_current)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui
                        .ask_active_question_idx
                        .insert(req_next.clone(), active_step + 1);
                })
                .build(k)
                .key(format!("ask-next:{req_key}")),
        );
    } else {
        let req_send = req_key.clone();
        let spec_send = spec;
        let ws_send = workspace_id;
        let tid_send = thread_id;
        let id_send = request_id.clone();
        footer = footer.child(
            base::primary_button("Send")
                .control_size(ControlSize::Small)
                .disabled(!can_submit_current)
                .on_press(move |s: &mut AppState| {
                    let _ = dispatch_ask_submit(
                        s, &req_send, &spec_send, &ws_send, &tid_send, &id_send,
                    );
                })
                .build(k)
                .key(format!("ask-send:{req_key}")),
        );
    }

    build_elevated_interaction_card(card_el_key, t, card.child(footer))
}

fn dispatch_ask_skip(
    s: &mut AppState,
    _req_key: &str,
    spec: &AskPromptSpec,
    workspace_id: &str,
    thread_id: &str,
    id: &JsonRpcLiteId,
) {
    prune_resolved_ask_state(s);
    if spec.is_multi_structured {
        let mut answers = HashMap::new();
        for q in &spec.questions {
            answers.insert(
                q.id.clone(),
                serde_json::json!({ "answers": [ASK_SKIP_TOKEN] }),
            );
        }
        s.dispatch(Action::Chat(ChatAction::SubmitUserInput {
            workspace_id: workspace_id.to_string(),
            thread_id: thread_id.to_string(),
            id: id.clone(),
            answers,
        }));
    } else {
        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
            workspace_id: workspace_id.to_string(),
            thread_id: thread_id.to_string(),
            id: id.clone(),
            response: ServerRequestReceiptResponse::Ask {
                answer: ASK_SKIP_TOKEN.to_string(),
            },
        }));
    }
}

fn dispatch_ask_submit(
    s: &mut AppState,
    req_key: &str,
    spec: &AskPromptSpec,
    workspace_id: &str,
    thread_id: &str,
    id: &JsonRpcLiteId,
) -> bool {
    prune_resolved_ask_state(s);
    if !spec.is_multi_structured {
        let q = &spec.questions[0];
        let q_state_key = format!("{req_key}:{}", q.id);
        let typed = s
            .chat_ui
            .ask_text_edits
            .get(&q_state_key)
            .map(|e| e.text.trim().to_string())
            .filter(|v| !v.is_empty());
        let selected = s
            .chat_ui
            .ask_selected_options
            .get(&q_state_key)
            .cloned()
            .unwrap_or_default();
        let mut vals = selected;
        if let Some(t) = typed {
            if q.multi_select {
                if !vals.iter().any(|x| x == &t) {
                    vals.push(t);
                }
            } else {
                vals.clear();
                vals.push(t);
            }
        }
        if vals.is_empty() {
            return false;
        }
        let answer = vals.join(", ");
        s.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
            workspace_id: workspace_id.to_string(),
            thread_id: thread_id.to_string(),
            id: id.clone(),
            response: ServerRequestReceiptResponse::Ask { answer },
        }));
        return true;
    }

    let mut answers = HashMap::new();
    for q in &spec.questions {
        let q_state_key = format!("{req_key}:{}", q.id);
        let mut vals = s
            .chat_ui
            .ask_selected_options
            .get(&q_state_key)
            .cloned()
            .unwrap_or_default();
        if let Some(typed) = s
            .chat_ui
            .ask_text_edits
            .get(&q_state_key)
            .map(|e| e.text.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            if q.multi_select {
                if !vals.iter().any(|x| x == &typed) {
                    vals.push(typed);
                }
            } else {
                vals.clear();
                vals.push(typed);
            }
        }
        if vals.is_empty() {
            vals.push(ASK_SKIP_TOKEN.to_string());
        }
        answers.insert(q.id.clone(), serde_json::json!({ "answers": vals }));
    }

    s.dispatch(Action::Chat(ChatAction::SubmitUserInput {
        workspace_id: workspace_id.to_string(),
        thread_id: thread_id.to_string(),
        id: id.clone(),
        answers,
    }));
    true
}

fn prune_resolved_ask_state(s: &mut AppState) {
    let active_req_keys: HashSet<String> = s
        .thread_runtime_by_id
        .values()
        .flat_map(|rt| rt.pending_interactions.iter())
        .filter_map(|item| match item {
            ChatInteraction::UserInput { request_id, .. } => Some(request_id_key(request_id)),
            _ => None,
        })
        .collect();
    s.chat_ui.retain_active_ask_requests(&active_req_keys);
}

fn build_card_header(
    k: &Kit,
    t: &ThemeTokens,
    badge: &str,
    tone: Tone,
    badge_icon: &'static rune::Icon,
    position: usize,
    total: usize,
) -> El {
    let mut hdr = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(7.0)
        .child(icon(badge_icon, layout::ICON_SM).color(match tone {
            Tone::Danger => t.danger,
            _ => t.text_muted,
        }))
        .child(
            text(badge)
                .font(k.ty.ui_medium)
                .color(t.text_muted)
                .shrink()
                .wrap_anywhere(),
        )
        .child(spacer());

    if total > 1 {
        hdr = hdr.child(position_label(t, position, total));
    }
    hdr
}

/// Renders a monospace command or path preview clipped inside a layout-accounted rounded box
/// so long or unbroken tokens wrap cleanly within generous inner padding.
fn build_code_preview_box(
    t: &ThemeTokens,
    key: String,
    content: &str,
    font: TextStyle,
    py: f32,
    command_prefix: bool,
) -> El {
    let inner = if command_prefix {
        row()
            .w_full()
            .min_w(0.0)
            .px(14.0)
            .py(py)
            .gap(8.0)
            .items_start()
            .child(text("$").font(font).color(t.text_faint).shrink())
            .child(
                text(content.to_string())
                    .key(format!("{key}:text"))
                    .font(font)
                    .color(t.text_base)
                    .wrap_anywhere()
                    .selectable(true)
                    .grow(1.0)
                    .min_w(0.0),
            )
    } else {
        col().w_full().min_w(0.0).px(14.0).py(py).child(
            text(content.to_string())
                .key(format!("{key}:text"))
                .font(font)
                .color(t.text_base)
                .wrap_anywhere()
                .selectable(true)
                .w_full()
                .min_w(0.0),
        )
    };

    col()
        .key(key.clone())
        .dir(Direction::Ltr)
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(t.code_bg)
        .clip_rounded(layout::RADIUS_MD)
        .child(
            col()
                .key(format!("{key}:scroll"))
                .w_full()
                .min_w(0.0)
                .max_h(160.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                // Fade an edge only while it hides command lines, so a long command never ends in
                // a half-cut line that looks like the whole command.
                .scroll_edge_fade(20.0)
                .child(inner),
        )
}

fn build_error_strip(k: &Kit, t: &ThemeTokens, err: &str) -> El {
    row()
        .w_full()
        .items_start()
        .gap(layout::SPACE_SM)
        .px(layout::ROW_PX)
        .py(layout::SPACE_SM)
        .radius(layout::RADIUS_MD)
        .fill(base::Tone::Danger.fill(k, t))
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.danger).mt(2.0))
        .child(
            text(err.to_string())
                .font(t.ui_small)
                .color(t.danger)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn queued_approvals_wrap_before_clipping_the_risk_path_or_either_action() {
        use rune::{Cx, Env, Runtime};

        const DIRECTORY: &str =
            "C:/Projects/long-folder-name-with-no-breaks/another-long-directory/review";
        fn view(_: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(true, false, false);
            let command = build_command_approval_card(
                &k,
                &t,
                "ws".into(),
                "th".into(),
                &JsonRpcLiteId::Number(42),
                "cmd",
                None,
                Some("cargo test -p cowork-desktop"),
                Some(DIRECTORY),
                Some("Verify the changes"),
                Some("sandbox"),
                false,
                1,
                2,
                None,
            );
            let file = build_file_approval_card(
                &k,
                &t,
                "ws".into(),
                "th".into(),
                &JsonRpcLiteId::Number(43),
                "file",
                Some("review.pdf"),
                Some("requires_manual_review"),
                2,
                2,
                None,
            );
            col().w_full().child(command).child(file)
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (716.0, 1260.0),
            Env::new(true, 1.5),
        );
        for width in [716.0, 320.0, 218.0] {
            rt.set_viewport((width, 1260.0), 1.5);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            for label in [
                "Re-run outside sandbox?",
                "Full access",
                DIRECTORY,
                "1 of 2",
                "Allow file access",
                "Outside workspace",
                "2 of 2",
            ] {
                let [x, _, w, h] = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(label))
                    .unwrap()
                    .rect;
                assert!(
                    x >= 0.0 && w > 0.0 && x + w <= width,
                    "{label} at {x} + {w} in {width}"
                );
                if label == DIRECTORY && width <= 320.0 {
                    assert!(h > 30.0);
                }
            }
            for (deny, allow) in [("deny:42", "approve:42"), ("file-deny:43", "file-allow:43")] {
                let [x, y, w, h] = rt.presented(deny).unwrap().0;
                let [ax, ay, aw, _] = rt.presented(allow).unwrap().0;
                assert!(x >= 0.0 && ax >= 0.0 && x + w <= width && ax + aw <= width);
                assert!(x + w <= ax || y + h <= ay);
            }
            assert!(rt.state.services.emitted_native_commands.is_empty());
        }
    }

    #[test]
    fn parses_canonical_single_ask_payload() {
        let parsed = parse_ask_prompt_spec(&json!({
            "question": "Which environment?",
            "options": ["staging", "prod"]
        }));
        assert!(!parsed.is_multi_structured);
        assert_eq!(parsed.questions.len(), 1);
        assert_eq!(parsed.questions[0].question, "Which environment?");
        assert_eq!(parsed.questions[0].options.len(), 2);
    }

    #[test]
    fn parses_structured_multi_question_payload_and_null_fallback() {
        let parsed = parse_ask_prompt_spec(&json!({
            "questions": [
                {
                    "id": "framework",
                    "header": "Stack",
                    "question": "Select framework",
                    "multiSelect": true,
                    "options": [{ "label": "Rune", "description": "Native desktop" }]
                }
            ]
        }));
        assert!(parsed.is_multi_structured);
        assert_eq!(parsed.questions[0].id, "framework");
        assert!(parsed.questions[0].multi_select);
        assert_eq!(
            parsed.questions[0].options[0].description.as_deref(),
            Some("Native desktop")
        );

        let fallback = parse_ask_prompt_spec(&Value::Null);
        assert!(!fallback.is_multi_structured);
        assert_eq!(fallback.questions[0].question, ASK_QUESTION_FALLBACK);
    }

    #[test]
    fn a_question_that_is_no_command_shows_its_own_heading_and_what_it_means() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(true, false, false);
            cx.foreground(t.text_base);
            let pending = &s.thread_runtime_by_id["t"].pending_interactions;
            let cards = pending.iter().map(|asked| {
                let errors = HashMap::new();
                build_interaction_card(s, &k, &t, Some("ws"), "t", asked, 1, 1, &errors)
            });
            col().w_full().children(cards)
        }

        let mut state = AppState::default();
        state.workspaces.push(crate::state::WorkspaceRecord {
            id: "ws".into(),
            ..Default::default()
        });
        state.apply_store_event(crate::actions::StoreEvent::WsServerRequest {
            workspace_id: "ws".into(),
            id: JsonRpcLiteId::Number(1),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({
                "threadId": "t",
                "itemId": "item",
                "title": "Run the macro Module1.Fill in book.xlsm?",
                "command": "Run the Excel macro Module1.Fill in /ws/book.xlsm and change this file",
                "dangerous": true,
                "reason": "requires_manual_review",
                "detail": "It can change the whole workbook.",
            }),
        });
        let mut rt = Runtime::new(state, view, (716.0, 600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let shown = rt.accessibility_json().to_string();
        for words in [
            "Run the macro Module1.Fill in book.xlsm?",
            "in /ws/book.xlsm and change this file",
            "It can change the whole workbook.",
        ] {
            assert!(shown.contains(words), "{words} in {shown}");
        }
        for words in ["dangerous command", "requires_manual_review", "\"$\""] {
            assert!(!shown.contains(words), "{words} in {shown}");
        }
    }

    #[test]
    fn canonical_dangerous_flag_renders_high_risk_command_approval_header() {
        let (heading, badge, tone) = command_approval_title_and_badge(false, true, None);
        assert_eq!(heading, "Run potentially dangerous command?");
        assert_eq!(badge, "High risk");
        assert!(matches!(tone, Tone::Danger));
    }

    #[test]
    fn multi_question_single_select_custom_text_replaces_selected_option() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.workspace_socket_by_id
            .insert("ws-1".into(), crate::ws::WsConnectionState::Connected);
        let spec = parse_ask_prompt_spec(&json!({
            "questions": [
                {
                    "id": "q0",
                    "question": "Pick one",
                    "multiSelect": false,
                    "options": ["Option A", "Option B"]
                },
                {
                    "id": "q1",
                    "question": "Pick many",
                    "multiSelect": true,
                    "options": ["X", "Y"]
                }
            ]
        }));
        let id = cowork_protocol::JsonRpcLiteId::Number(7);
        let req_key = request_id_key(&id);
        s.thread_runtime_by_id
            .entry("th-1".into())
            .or_default()
            .pending_interactions
            .push(ChatInteraction::UserInput {
                request_id: id.clone(),
                item_id: "ask-1".into(),
                questions: json!([]),
            });
        s.chat_ui
            .ask_selected_options
            .insert(format!("{req_key}:q0"), vec!["Option A".to_string()]);
        s.chat_ui
            .ask_text_edits
            .insert(format!("{req_key}:q0"), TextEdit::new("custom answer"));
        s.chat_ui
            .ask_selected_options
            .insert(format!("{req_key}:q1"), vec!["X".to_string()]);
        s.chat_ui
            .ask_text_edits
            .insert(format!("{req_key}:q1"), TextEdit::new("extra"));

        assert!(dispatch_ask_submit(
            &mut s, &req_key, &spec, "ws-1", "th-1", &id
        ));
        let sent = s
            .services
            .emitted_ws_commands
            .iter()
            .find_map(|cmd| match cmd {
                crate::ws::WsCommand::SendServerResponse { result, .. } => Some(result.clone()),
                _ => None,
            })
            .expect("expected SendServerResponse for multi-question ask");
        assert_eq!(
            sent["answers"]["q0"]["answers"],
            json!(["custom answer"]),
            "single-select question must not submit both selected option and custom text"
        );
        assert_eq!(sent["answers"]["q1"]["answers"], json!(["X", "extra"]));
    }
}
