//! Chat-scoped modals and recovery prompts (`CancelSubagentsDialog`, `TranscriptDeliveryRecovery`).

use rune::{El, col, icon, row, spacer, text};
use rune_kit::{ControlSize, Dialog, Kit};

use crate::actions::{Action, ChatAction};
use crate::state::{AppState, TranscriptDeliveryFailure};
use crate::theme::{ThemeTokens, layout};
use crate::views::base;

use super::icons;
use super::model::count_active_child_agents;

/// Mounts the confirmation dialog when stopping a turn that has running subagents.
pub fn build_cancel_subagents_dialog(s: &AppState, k: &Kit, overlays: &mut Vec<El>) {
    if !s.chat_ui.cancel_subagents_open {
        return;
    }
    let Some(thread) = s
        .chat_ui
        .cancel_subagents_thread_id
        .as_deref()
        .and_then(|id| s.threads.iter().find(|t| t.id == id))
    else {
        return;
    };
    let tid = thread.id.clone();
    let running_count = s
        .thread_runtime_by_id
        .get(&tid)
        .map(|rt| count_active_child_agents(&rt.agents))
        .unwrap_or(0);

    let description = if running_count == 1 {
        "1 background subagent is still running. Stop it along with this turn, or keep it running?"
            .to_string()
    } else if running_count > 1 {
        format!(
            "{running_count} background subagents are still running. Stop them along with this turn, or keep them running?"
        )
    } else {
        "Stop this active turn and any background subagents?".to_string()
    };

    let tid_keep = tid.clone();
    let tid_all = tid;

    let dialog = Dialog::new("cancel-subagents-dialog", "Stop running subagents?")
        .open(true)
        .width(460.0)
        .fit()
        .click_outside(true)
        .on_close(close_cancel_subagents_dialog)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .pb(16.0)
                .gap(12.0)
                .child(
                    text(description)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .pt(4.0)
                        .child(spacer())
                        .child(
                            base::ghost_button("Cancel")
                                .control_size(ControlSize::Regular)
                                .on_press(close_cancel_subagents_dialog)
                                .build(k)
                                .key("cancel-subagents-cancel"),
                        )
                        .child(
                            base::secondary_button("Keep subagents")
                                .control_size(ControlSize::Regular)
                                .on_press(move |s: &mut AppState| {
                                    close_cancel_subagents_dialog(s);
                                    s.dispatch(Action::Chat(ChatAction::CancelTurn {
                                        thread_id: tid_keep.clone(),
                                        include_subagents: false,
                                    }));
                                })
                                .build(k)
                                .key("cancel-subagents-keep"),
                        )
                        .child(
                            base::danger_button("Stop all")
                                .control_size(ControlSize::Regular)
                                .on_press(move |s: &mut AppState| {
                                    close_cancel_subagents_dialog(s);
                                    s.dispatch(Action::Chat(ChatAction::CancelTurn {
                                        thread_id: tid_all.clone(),
                                        include_subagents: true,
                                    }));
                                })
                                .build(k)
                                .key("cancel-subagents-all"),
                        ),
                ),
        );
    s.motion_tokens().build_dialog(dialog, k, overlays);
}

fn close_cancel_subagents_dialog(s: &mut AppState) {
    s.chat_ui.cancel_subagents_open = false;
    s.chat_ui.cancel_subagents_thread_id = None;
}

/// Non-blocking recovery card shown when a thread transcript fails to hydrate or sync cleanly.
pub fn build_transcript_recovery_banner(
    k: &Kit,
    t: &ThemeTokens,
    thread_id: &str,
    failure: &TranscriptDeliveryFailure,
) -> El {
    let tid_dismiss = thread_id.to_string();
    let tid_retry = thread_id.to_string();

    let card = row()
        .key("transcript-delivery-recovery")
        .w_full()
        .max_w(720.0)
        .items_center()
        .gap(layout::SPACE_MD)
        .px(layout::SPACE_MD)
        .py(layout::ROW_GAP)
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.danger))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("Transcript sync issue")
                        .font(k.ty.ui_medium)
                        .color(t.text_base),
                )
                .child(
                    text(failure.message.clone())
                        .font(t.body)
                        .color(t.text_muted)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    base::ghost_button("Dismiss")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            s.dispatch(Action::Chat(
                                ChatAction::DismissTranscriptDeliveryFailure {
                                    thread_id: tid_dismiss.clone(),
                                },
                            ));
                        })
                        .build(k)
                        .key("recovery-dismiss"),
                )
                .children(failure.recoverable.then(|| {
                    base::secondary_button("Retry sync")
                        .control_size(ControlSize::Small)
                        .icon(&icons::ROTATE_CCW)
                        .on_press(move |s: &mut AppState| {
                            s.dispatch(Action::Chat(ChatAction::RetryTranscriptDelivery {
                                thread_id: tid_retry.clone(),
                            }));
                        })
                        .build(k)
                        .key("recovery-retry")
                })),
        );

    row()
        .key("transcript-delivery-recovery-wrap")
        .w_full()
        .justify_center()
        .px(20.0)
        .pt(6.0)
        .child(base::popover_surface(k, t, card).radius(layout::RADIUS_LG))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{Action, NavAction};
    use crate::state::ThreadRecord;

    #[test]
    fn stale_cancel_subagents_modal_never_falls_back_to_unrelated_active_thread() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.threads.push(ThreadRecord {
            id: "th-b".into(),
            workspace_id: "ws-1".into(),
            title: "Unrelated active thread".into(),
            ..Default::default()
        });
        s.dispatch(Action::Navigate(NavAction::OpenThread("th-b".into())));
        s.chat_ui.cancel_subagents_open = true;
        s.chat_ui.cancel_subagents_thread_id = Some("th-deleted-a".into());

        let (kit, _) = crate::theme::build_kit(false, false, false);
        let mut overlays = Vec::new();
        build_cancel_subagents_dialog(&s, &kit, &mut overlays);
        assert!(
            overlays.is_empty(),
            "stale cancel_subagents modal for deleted thread must not rebind to active thread"
        );
    }
}
