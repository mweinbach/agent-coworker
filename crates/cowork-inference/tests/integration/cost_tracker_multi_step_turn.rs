//! Regression: a multi-step turn records usage once per provider step under the same turn id.
//! The steps must fold into one logical turn (`turnUsageAggregator.ts` parity) so
//! `totalTurns`, per-model `turns`, and the turn history are not inflated, while the budget
//! is still charged after every step.

use std::collections::HashMap;

use cowork_config::ProviderName;
use cowork_inference::{
    BudgetThresholds, CostTrackerEvent, ModelTurnUsage, PricingEngine, SessionCostTracker,
    SessionUsageSnapshot, TurnUsage,
};
use serde_json::json;

fn engine() -> PricingEngine {
    let mut env = HashMap::new();
    env.insert(
        "COWORK_MODEL_PRICING_OVERRIDES".to_owned(),
        json!({ "openai:gpt-multi-step": {"inputPerMillion": 1.0, "outputPerMillion": 2.0} })
            .to_string(),
    );
    PricingEngine::from_env(&env)
}

fn step_usage(prompt: u64, completion: u64) -> TurnUsage {
    TurnUsage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        reasoning_output_tokens: Some(10),
        ..TurnUsage::default()
    }
}

#[test]
fn three_step_turn_records_one_aggregated_turn() {
    let engine = engine();
    let mut tracker = SessionCostTracker::new(
        "sess",
        Some(BudgetThresholds {
            warn_at_usd: None,
            stop_at_usd: Some(0.004),
        }),
    );
    let record = |tracker: &mut SessionCostTracker, turn: &str, usage: TurnUsage| {
        tracker.record_turn_with_engine(
            turn,
            ProviderName::Openai,
            "gpt-multi-step",
            usage,
            None,
            &engine,
        )
    };

    record(&mut tracker, "turn_0", step_usage(500, 0));
    // $0.001 + $0.002 + $0.003 across three steps of one turn.
    record(&mut tracker, "turn_1", step_usage(1_000, 0));
    assert!(!tracker.is_budget_exceeded());
    record(&mut tracker, "turn_1", step_usage(0, 1_000));
    assert!(!tracker.is_budget_exceeded());
    let last = record(&mut tracker, "turn_1", step_usage(1_000, 1_000));
    // Budget is still enforced per step: the third step crosses stopAtUsd mid-turn.
    assert!(tracker.is_budget_exceeded());

    let snap = tracker.get_snapshot();
    assert_eq!(snap.total_turns, 2);
    assert_eq!(snap.turns.len(), 2);
    let turn = &snap.turns[1];
    assert_eq!(turn, &last);
    assert_eq!(turn.turn_id, "turn_1");
    assert_eq!(turn.turn_index, 1);
    assert_eq!(turn.usage.prompt_tokens, 2_000);
    assert_eq!(turn.usage.completion_tokens, 2_000);
    assert_eq!(turn.usage.total_tokens, 4_000);
    assert_eq!(turn.usage.reasoning_output_tokens, Some(30));
    assert!((turn.estimated_cost_usd.unwrap() - 0.006).abs() < 1e-12);

    assert_eq!(snap.total_prompt_tokens, 2_500);
    assert_eq!(snap.total_tokens, 4_500);
    assert!((snap.estimated_total_cost_usd.unwrap() - 0.0065).abs() < 1e-12);
    assert_eq!(snap.by_model.len(), 1);
    assert_eq!(snap.by_model[0].turns, 2);
    assert_eq!(snap.by_model[0].total_tokens, 4_500);

    // A new turn id still starts a new entry.
    record(&mut tracker, "turn_2", step_usage(1, 1));
    let snap = tracker.get_snapshot();
    assert_eq!(snap.total_turns, 3);
    assert_eq!(snap.turns.len(), 3);
    assert_eq!(snap.by_model[0].turns, 3);
}

// A step that ran several models (an Opus parent with native subagents on Haiku) reports one
// combined usage plus a per-model split. Each model's tokens must be priced at that model's
// rates and summed under that model, while the step still counts as one turn.

const OPUS: &str = "claude-opus-4-8";
const HAIKU: &str = "claude-haiku-4-5";

fn mixed_engine() -> PricingEngine {
    let mut env = HashMap::new();
    env.insert(
        "COWORK_MODEL_PRICING_OVERRIDES".to_owned(),
        json!({
            "claude-sdk:claude-opus-4-8": {"inputPerMillion": 10.0, "outputPerMillion": 50.0},
            "claude-sdk:claude-haiku-4-5": {"inputPerMillion": 1.0, "outputPerMillion": 5.0},
        })
        .to_string(),
    );
    PricingEngine::from_env(&env)
}

fn usage(prompt: u64, completion: u64) -> TurnUsage {
    TurnUsage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        ..TurnUsage::default()
    }
}

fn split(parts: &[(&str, TurnUsage)]) -> Vec<ModelTurnUsage> {
    parts
        .iter()
        .map(|(model, usage)| ModelTurnUsage {
            model: (*model).to_owned(),
            usage: usage.clone(),
        })
        .collect()
}

fn sum(parts: &[(&str, TurnUsage)]) -> TurnUsage {
    let (p, c) = parts.iter().fold((0, 0), |(p, c), (_, u)| {
        (p + u.prompt_tokens, c + u.completion_tokens)
    });
    usage(p, c)
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|v| (v - expected).abs() < 1e-9)
}

#[test]
fn mixed_model_step_is_priced_per_model_and_counts_one_turn() {
    let engine = mixed_engine();
    // Opus: $10 + $5 = $15. Haiku: $1 + $0.5 = $1.5. Pricing the sum at Opus rates would give
    // $30 and cross the $20 hard cap.
    let parts = [
        (OPUS, usage(1_000_000, 100_000)),
        (HAIKU, usage(1_000_000, 100_000)),
    ];
    let mut tracker = SessionCostTracker::new(
        "sess",
        Some(BudgetThresholds {
            warn_at_usd: Some(16.0),
            stop_at_usd: Some(20.0),
        }),
    );
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = events.clone();
    tracker.add_listener(move |evt| sink.lock().unwrap().push(evt.clone()));

    let entry = tracker.record_turn_by_model_with_engine(
        "turn_1",
        ProviderName::ClaudeSdk,
        OPUS,
        sum(&parts),
        &split(&parts),
        &engine,
    );

    assert_eq!(entry.model, OPUS);
    assert_eq!(entry.usage, usage(2_000_000, 200_000));
    assert!(close(entry.estimated_cost_usd, 16.5));

    let snap = tracker.get_snapshot();
    assert_eq!(snap.total_turns, 1);
    assert_eq!(snap.turns.len(), 1);
    assert_eq!(snap.total_prompt_tokens, 2_000_000);
    assert_eq!(snap.total_completion_tokens, 200_000);
    assert_eq!(snap.total_tokens, 2_200_000);
    assert!(close(snap.estimated_total_cost_usd, 16.5));
    let models: Vec<_> = snap.by_model.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(models, [OPUS, HAIKU]);
    for (summary, cost) in snap.by_model.iter().zip([15.0, 1.5]) {
        assert_eq!(summary.turns, 1);
        assert_eq!(summary.total_prompt_tokens, 1_000_000);
        assert_eq!(summary.total_completion_tokens, 100_000);
        assert!(close(summary.estimated_cost_usd, cost), "{summary:?}");
    }

    // The budget sees the correctly priced $16.5: past the warning, short of the hard cap.
    let status = tracker.get_budget_status();
    assert!(status.warning_triggered);
    assert!(!status.stop_triggered);
    assert!(!tracker.is_budget_exceeded());
    let events = events.lock().unwrap();
    let recorded = events
        .iter()
        .filter(|e| matches!(e, CostTrackerEvent::TurnRecorded { .. }))
        .count();
    assert_eq!(recorded, 1, "one step records one turn event");
    assert!(events.iter().any(|e| matches!(
        e,
        CostTrackerEvent::BudgetWarning { current_cost_usd, .. } if (current_cost_usd - 16.5).abs() < 1e-9
    )));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, CostTrackerEvent::BudgetExceeded { .. }))
    );
    drop(events);

    // A second step of the same turn that again uses both models still counts one turn each.
    tracker.record_turn_by_model_with_engine(
        "turn_1",
        ProviderName::ClaudeSdk,
        OPUS,
        sum(&parts),
        &split(&parts),
        &engine,
    );
    let snap = tracker.get_snapshot();
    assert_eq!(snap.total_turns, 1);
    assert_eq!(snap.by_model[0].turns, 1);
    assert_eq!(snap.by_model[1].turns, 1);
    assert_eq!(snap.by_model[1].total_prompt_tokens, 2_000_000);
    assert!(close(snap.estimated_total_cost_usd, 33.0));
    assert!(tracker.is_budget_exceeded());
}

#[test]
fn unpriced_model_in_a_split_is_charged_at_the_primary_rates() {
    let engine = mixed_engine();
    assert!(
        engine
            .resolve(ProviderName::ClaudeSdk, "mystery-model-1")
            .is_none()
    );
    let parts = [
        (OPUS, usage(1_000_000, 0)),
        ("mystery-model-1", usage(1_000_000, 0)),
        (HAIKU, usage(1_000_000, 0)),
    ];
    let mut tracker = SessionCostTracker::new("sess", None);
    tracker.record_turn_by_model_with_engine(
        "turn_1",
        ProviderName::ClaudeSdk,
        OPUS,
        sum(&parts),
        &split(&parts),
        &engine,
    );
    let snap = tracker.get_snapshot();
    // The session cost stays known: the unpriced model's tokens are charged as Opus.
    assert!(close(snap.estimated_total_cost_usd, 21.0));
    assert!(snap.cost_tracking_available);
    let models: Vec<_> = snap.by_model.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(models, [OPUS, HAIKU]);
    assert_eq!(snap.by_model[0].total_prompt_tokens, 2_000_000);
    assert_eq!(snap.total_prompt_tokens, 3_000_000);
}

/// Snapshot with its wall-clock timestamps cleared, for comparing two trackers.
fn timeless(tracker: &SessionCostTracker) -> SessionUsageSnapshot {
    let mut snap = tracker.get_snapshot();
    snap.created_at.clear();
    snap.updated_at.clear();
    for turn in &mut snap.turns {
        turn.timestamp.clear();
    }
    snap
}

#[test]
fn single_model_step_records_exactly_like_record_turn() {
    let engine = mixed_engine();
    let budget = Some(BudgetThresholds {
        warn_at_usd: Some(1.0),
        stop_at_usd: Some(30.0),
    });
    let step = usage(1_000_000, 100_000);
    let not_adding_up = [(OPUS, usage(10, 1)), (HAIKU, usage(10, 1))];
    let splits: [Vec<ModelTurnUsage>; 3] = [
        // No split (every other provider).
        Vec::new(),
        // A split naming only the primary model (a Claude run with one model).
        split(&[(OPUS, step.clone())]),
        // A split that does not add up to the step's usage is ignored.
        split(&not_adding_up),
    ];
    for model_usages in splits {
        let mut baseline = SessionCostTracker::new("sess", budget);
        let mut split_tracker = SessionCostTracker::new("sess", budget);
        let baseline_events = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let split_events = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let (b, s) = (baseline_events.clone(), split_events.clone());
        baseline.add_listener(move |_| *b.lock().unwrap() += 1);
        split_tracker.add_listener(move |_| *s.lock().unwrap() += 1);
        for turn in ["turn_1", "turn_1", "turn_2"] {
            let mut a = baseline.record_turn_with_engine(
                turn,
                ProviderName::ClaudeSdk,
                OPUS,
                step.clone(),
                None,
                &engine,
            );
            let mut b = split_tracker.record_turn_by_model_with_engine(
                turn,
                ProviderName::ClaudeSdk,
                OPUS,
                step.clone(),
                &model_usages,
                &engine,
            );
            a.timestamp.clear();
            b.timestamp.clear();
            assert_eq!(a, b);
        }
        assert_eq!(timeless(&baseline), timeless(&split_tracker));
        assert_eq!(
            *baseline_events.lock().unwrap(),
            *split_events.lock().unwrap()
        );
    }
}

#[test]
fn cost_tracker_rejects_negative_cost_updates_budget_before_turn_recorded_and_skips_empty_unpriced_primary()
 {
    let engine = mixed_engine();

    // 1. Negative estimated_cost_usd must not reduce cumulative spend or bypass stop_at_usd.
    let mut tracker = SessionCostTracker::new(
        "sess-neg",
        Some(BudgetThresholds {
            warn_at_usd: Some(2.0),
            stop_at_usd: Some(5.0),
        }),
    );
    tracker.record_turn_with_engine(
        "t1",
        ProviderName::Anthropic,
        "custom-unpriced",
        TurnUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            estimated_cost_usd: Some(4.5),
            ..TurnUsage::default()
        },
        None,
        &engine,
    );
    assert!(close(tracker.get_snapshot().estimated_total_cost_usd, 4.5));
    let neg_entry = tracker.record_turn_with_engine(
        "t2",
        ProviderName::Anthropic,
        "custom-unpriced",
        TurnUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            estimated_cost_usd: Some(-10.0),
            ..TurnUsage::default()
        },
        None,
        &engine,
    );
    assert!(neg_entry.estimated_cost_usd.is_none());
    assert!(tracker.get_snapshot().estimated_total_cost_usd.is_none());

    // 2. TurnRecorded snapshot carries updated warning_triggered / stop_triggered flags.
    let mut tracker2 = SessionCostTracker::new(
        "sess-flags",
        Some(BudgetThresholds {
            warn_at_usd: Some(0.5),
            stop_at_usd: Some(1.0),
        }),
    );
    let recorded_flags = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let rf_clone = recorded_flags.clone();
    tracker2.add_listener(move |evt| {
        if let CostTrackerEvent::TurnRecorded { cumulative, .. } = evt {
            rf_clone.lock().unwrap().push((
                cumulative.budget_status.warning_triggered,
                cumulative.budget_status.stop_triggered,
            ));
        }
    });
    tracker2.record_turn_with_engine(
        "t1",
        ProviderName::Anthropic,
        "custom-unpriced",
        TurnUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            estimated_cost_usd: Some(1.5),
            ..TurnUsage::default()
        },
        None,
        &engine,
    );
    assert_eq!(*recorded_flags.lock().unwrap(), vec![(true, true)]);

    // 3. Zero-token unpriced primary does not poison a priced multi-model turn.
    let mut tracker3 = SessionCostTracker::new("sess-router", None);
    let parts = [(HAIKU, usage(1_000_000, 100_000))];
    tracker3.record_turn_by_model_with_engine(
        "t1",
        ProviderName::ClaudeSdk,
        "custom-unpriced-router",
        sum(&parts),
        &split(&parts),
        &engine,
    );
    let snap3 = tracker3.get_snapshot();
    assert!(snap3.cost_tracking_available);
    assert!(close(snap3.estimated_total_cost_usd, 1.5));
    assert_eq!(snap3.by_model.len(), 1);
    assert_eq!(snap3.by_model[0].model, HAIKU);

    // 4. Token additions saturate instead of overflowing u64.
    let mut tracker4 = SessionCostTracker::new("sess-overflow", None);
    let huge = TurnUsage {
        prompt_tokens: u64::MAX,
        completion_tokens: u64::MAX,
        total_tokens: u64::MAX,
        cached_prompt_tokens: Some(u64::MAX),
        cache_write_prompt_tokens: Some(u64::MAX),
        reasoning_output_tokens: Some(u64::MAX),
        estimated_cost_usd: None,
    };
    tracker4.record_turn_with_engine(
        "t1",
        ProviderName::Anthropic,
        "custom-unpriced",
        huge.clone(),
        None,
        &engine,
    );
    tracker4.record_turn_with_engine(
        "t1",
        ProviderName::Anthropic,
        "custom-unpriced",
        huge,
        None,
        &engine,
    );
    let snap4 = tracker4.get_snapshot();
    assert_eq!(snap4.total_prompt_tokens, u64::MAX);
    assert_eq!(snap4.total_tokens, u64::MAX);
}
