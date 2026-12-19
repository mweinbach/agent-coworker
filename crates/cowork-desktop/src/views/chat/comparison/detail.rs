//! Focused, read-only report for a two-option handoff. Only an explicit visualization
//! reference is rendered as a figure; the option values themselves are always plain text.

use std::borrow::Cow;

use rune::{El, ScrollSpec, col, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

use super::ComparisonView;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, trace::BACK_CHEVRON};
use crate::views::chat::genui::{handoff, spec_str};
use crate::views::chat::{icons, interactive_chart};

pub(crate) fn view(
    k: &Kit,
    t: &ThemeTokens,
    detail: &ComparisonView,
    charts: &super::super::interactive_chart::Charts,
    cache: Option<&rune::ImageCache>,
) -> El {
    let spec = detail.spec.as_ref();
    let workspace = detail.workspace_id.as_deref();
    let intro = section()
        .child(
            row()
                .items_center()
                .gap(layout::SPACE_SM)
                .child(
                    icon(&icons::GRID_2X2, layout::ICON_SM)
                        .color(t.accent)
                        .a11y_hidden(),
                )
                .child(eyebrow(t, "Agent comparison").color(t.accent)),
        )
        .child(
            text(spec_str(spec, "title").unwrap_or("Comparison").to_owned())
                .font(t.display)
                .color(t.text_base)
                .wrap_anywhere()
                .selectable(true)
                .role("heading")
                .level(1),
        )
        .children(spec_str(spec, "summary").map(|summary| body(t, summary).font(t.body_lg)));
    let mut report = col()
        .w_full()
        .min_w(0.0)
        .max_w(layout::TRANSCRIPT_MAX_WIDTH)
        .gap(layout::SPACE_XL)
        .child(intro);
    if let Some(chart_val) = spec.get("chart").filter(|v| v.is_object())
        && let Ok(chart) =
            serde_json::from_value::<cowork_protocol::chart::Chart>(chart_val.clone())
        && chart.validate().is_ok()
    {
        let chart_key = handoff_chart_key(&detail.thread_id, spec, &chart);
        report = report.child(interactive_chart::view(
            t,
            std::rc::Rc::new(chart),
            &chart_key,
            charts,
            None,
        ));
    } else if let Some(image_val) = spec.get("image").filter(|v| v.is_object()) {
        report = report.child(crate::views::chat::genui::image_cell(
            t,
            image_val,
            detail.workspace_path.as_deref(),
            cache,
            480.0,
        ));
    }
    report = report.child(criteria(k, t, detail));

    if let Some(question) = spec_str(spec, "question") {
        report = report.child(base::soft_well(
            t,
            row()
                .w_full()
                .min_w(0.0)
                .padding(layout::SPACE_LG)
                .gap(layout::SPACE_MD)
                .child(icon(&icons::LIGHTBULB, 19.0).color(t.accent).a11y_hidden())
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(layout::SPACE_XS)
                        .child(heading(t, "Open question").font(t.title_sm))
                        .child(body(t, question)),
                ),
        ));
    }
    if let Some(file) = spec.get("artifact").filter(|v| !v.is_null()) {
        report = report.child(section().child(heading(t, "Deliverable")).child(
            base::content_card(
                t,
                handoff::preview_file_row(k, t, file, workspace).key("comparison:artifact"),
            ),
        ));
    }
    if let Some(files) = spec.get("sources").and_then(Value::as_array)
        && !files.is_empty()
    {
        let files = files.iter().enumerate().map(|(i, file)| {
            handoff::file_row(k, t, file, workspace).key(format!("comparison:source:{i}"))
        });
        report = report.child(
            section()
                .child(heading(t, "Sources"))
                .child(base::content_card(t, base::setting_group(t, files))),
        );
    }

    let back = base::ghost_button("Back to chat")
        .icon(&BACK_CHEVRON)
        .on_press(|s: &mut crate::state::AppState, tx: &mut rune::Tx| {
            ComparisonView::close(s);
            tx.settle();
        })
        .build(k)
        .key("comparison-back");
    col()
        .key("comparison-report")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(row().px(layout::SPACE_MD).py(layout::SPACE_XS).child(back))
        .child(base::hairline(t))
        .child(
            k.scroll_bar(
                col()
                    .key("comparison-scroll")
                    .w_full()
                    .min_w(0.0)
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .items_center()
                            .px(layout::SPACE_LG)
                            .py(layout::SPACE_XL)
                            .child(report),
                    ),
            ),
        )
}

fn handoff_chart_key(
    thread_id: &str,
    spec: &Value,
    chart: &cowork_protocol::chart::Chart,
) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let norm_bits = |v: f64| {
        if v == 0.0 {
            0.0_f64.to_bits()
        } else {
            v.to_bits()
        }
    };
    let mut hasher = DefaultHasher::new();
    spec_str(spec, "id").hash(&mut hasher);
    spec_str(spec, "title").hash(&mut hasher);
    chart.title.hash(&mut hasher);
    std::mem::discriminant(&chart.kind).hash(&mut hasher);
    chart.unit.hash(&mut hasher);
    chart.labels.hash(&mut hasher);
    for series in &chart.series {
        series.name.hash(&mut hasher);
        series.values.len().hash(&mut hasher);
        for &v in &series.values {
            norm_bits(v).hash(&mut hasher);
        }
    }
    chart.target.map(norm_bits).hash(&mut hasher);
    format!(
        "{thread_id}:handoff-chart:{}:{}:{:016x}",
        chart.labels.len(),
        chart.series.len(),
        hasher.finish()
    )
}

fn section() -> El {
    col().w_full().min_w(0.0).gap(layout::SPACE_SM)
}

fn eyebrow(t: &ThemeTokens, s: &str) -> El {
    text(s.to_owned()).font(t.label).color(t.text_muted).wrap()
}

fn heading(t: &ThemeTokens, s: &str) -> El {
    text(s.to_owned())
        .font(t.title)
        .color(t.text_base)
        .role("heading")
        .level(2)
        .wrap()
}

fn body(t: &ThemeTokens, s: impl Into<String>) -> El {
    text(s.into())
        .font(t.body)
        .color(t.text_base)
        .min_w(0.0)
        .wrap_anywhere()
        .selectable(true)
}

// Wrap the pair as one unit so narrow panes put the criterion above both values.
// A zero basis keeps unlimited text in one option from borrowing width from the other.
fn columns(criterion: El, left: El, right: El) -> El {
    let cell = |content| col().w(0.0).min_w(0.0).grow(1.0).child(content);
    row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .child(col().min_w(158.0).grow(0.8).child(criterion))
        .child(
            row()
                .min_w(196.0)
                .grow(2.0)
                .gap(layout::SPACE_LG)
                .child(cell(left))
                .child(cell(right)),
        )
}

fn criteria(k: &Kit, t: &ThemeTokens, detail: &ComparisonView) -> El {
    let spec = detail.spec.as_ref();
    let options = spec
        .get("options")
        .and_then(handoff::option_names)
        .unwrap_or(["First option", "Second option"]);
    let rows = spec.get("comparison").and_then(Value::as_array);
    let toggle = base::checkbox_label(
        detail.differences_only,
        "Differences only",
        false,
        |s| {
            if let Some(report) = &mut s.chat_ui.comparison {
                report.differences_only = !report.differences_only;
            }
        },
        k,
        t,
    )
    .key("comparison-filter");
    let mut entries = Vec::new();
    let mut differences = 0;
    for (i, r) in rows.into_iter().flatten().enumerate() {
        let [left, right] = ["left", "right"].map(|key| value_text(r.get(key)));
        let differs = left != right;
        if differs {
            differences += 1;
        } else if detail.differences_only {
            continue;
        }
        let cell = |name: &str, value: Option<Cow<'_, str>>| {
            let label = match value {
                Some(value) if differs => body(t, value),
                Some(value) => body(t, value).color(t.text_muted),
                None => body(t, "Not provided").color(t.text_muted),
            };
            col()
                .min_w(0.0)
                .role("group")
                .label(name.to_owned())
                .child(label)
        };
        let criterion = body(t, spec_str(r, "criterion").unwrap_or("Unnamed criterion"))
            .font(t.title_sm)
            .role("heading")
            .level(3);
        entries.push(
            columns(criterion, cell(options[0], left), cell(options[1], right))
                .key(format!("comparison:criterion:{i}"))
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted),
        );
    }
    let empty = entries.is_empty();
    let noun = if differences == 1 {
        "difference"
    } else {
        "differences"
    };
    let mut table = col()
        .w_full()
        .min_w(0.0)
        .child(
            columns(
                eyebrow(t, &format!("{differences} {noun}")).font(t.body),
                body(t, options[0]).font(t.title_sm),
                body(t, options[1]).font(t.title_sm),
            )
            .key("comparison-legend")
            .fill(t.fill_soft),
        )
        .children(entries);
    if empty {
        let message = if rows.is_some_and(|rows| !rows.is_empty()) {
            "No differences in the reported values. Turn off the filter to see all criteria."
        } else {
            "No comparison criteria were provided."
        };
        table = table.child(
            body(t, message)
                .color(t.text_muted)
                .padding(layout::SPACE_LG),
        );
    }
    section()
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(layout::SPACE_SM)
                .child(heading(t, "Criteria").grow(1.0).min_w(0.0))
                .child(toggle),
        )
        // A removed value must not fade over the next row's value.
        .child(base::content_card(t, table.instant_changes()))
}

// Compare displayed text, not inferred quantities: "5" and "5%" can mean very
// different things. A supplied literal "Not provided" is distinct from a missing cell.
fn value_text(value: Option<&Value>) -> Option<Cow<'_, str>> {
    match value? {
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(Cow::Borrowed(s)),
        other => Some(Cow::Owned(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::value_text;
    use serde_json::json;

    #[test]
    fn both_options_stay_aligned_after_filtering_and_when_the_criterion_wraps() {
        use crate::state::AppState;
        use rune::{Cx, Env, Runtime};

        let mut state = AppState::default();
        crate::scene_comparison(&mut state);
        let mut rt = Runtime::new(
            state,
            |s: &AppState, _: &mut Cx<AppState>| {
                let (kit, t) = crate::theme::build_kit(false, false, false);
                super::criteria(&kit, &t, s.chat_ui.comparison.as_ref().unwrap())
            },
            (760.0, 800.0),
            Env::new(false, 1.5),
        );
        for (width, filtered) in [(760.0, false), (310.0, true), (620.0, true), (280.0, false)] {
            rt.state
                .chat_ui
                .comparison
                .as_mut()
                .unwrap()
                .differences_only = filtered;
            rt.set_viewport((width, 800.0), 1.5);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let els = rt.elements();
            let bounds = |value: &str| {
                els.iter()
                    .find(|e| !e.exiting && e.text.as_deref() == Some(value))
                    .unwrap_or_else(|| panic!("missing {value} at width {width}"))
                    .rect
            };
            bounds("3 differences");
            assert_eq!(
                els.iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some("Crew")),
                !filtered
            );
            let [x, y, w, _] = bounds("$6,500");
            let [right, y2, rw, _] = bounds("$7,200");
            assert!(x + w < right && right + rw <= width && y == y2);
            assert_eq!(bounds("Alder Studio")[0], x);
            assert_eq!(bounds("Finch Films")[0], right);
            let [label_x, label_y, label_w, label_h] = bounds("Production fee");
            if width < 400.0 {
                assert!(label_y + label_h <= y && label_x == x);
            } else {
                assert!(label_x + label_w < x && label_y == y);
            }
        }
    }

    #[test]
    fn differences_use_full_labels_without_inferring_units_or_rounding() {
        for (a, b) in [
            ("5%", "5"),
            ("$99 per seat", "$99 per month"),
            ("9007199254740992", "9007199254740993"),
        ] {
            assert_ne!(value_text(Some(&json!(a))), value_text(Some(&json!(b))));
        }
        assert_eq!(
            value_text(Some(&json!("<b>5</b>"))).as_deref(),
            Some("<b>5</b>")
        );
    }

    #[test]
    fn missing_cells_remain_distinct_from_authored_placeholders_and_zero() {
        for missing in [None, Some(json!(null)), Some(json!("  "))] {
            assert_eq!(value_text(missing.as_ref()), None);
        }
        assert_eq!(value_text(Some(&json!(0))).as_deref(), Some("0"));
        assert_eq!(
            value_text(Some(&json!("Not provided"))).as_deref(),
            Some("Not provided")
        );
    }

    #[test]
    fn distinct_comparison_handoffs_use_distinct_chart_keys() {
        let chart_a: cowork_protocol::chart::Chart = serde_json::from_value(json!({
            "title": "Latency",
            "kind": "bar",
            "unit": "ms",
            "labels": ["A", "B", "C"],
            "series": [
                {"name": "One", "values": [10, 20, 30]},
                {"name": "Two", "values": [15, 25, 35]}
            ]
        }))
        .unwrap();
        let chart_b: cowork_protocol::chart::Chart = serde_json::from_value(json!({
            "title": "Cost",
            "kind": "bar",
            "unit": "usd",
            "labels": ["X", "Y"],
            "series": [{"name": "Only", "values": [5, 8]}]
        }))
        .unwrap();
        let spec_a = json!({"id": "cmp-1", "title": "First comparison"});
        let spec_b = json!({"id": "cmp-2", "title": "Second comparison"});

        let key_a1 = super::handoff_chart_key("thread-1", &spec_a, &chart_a);
        let key_a2 = super::handoff_chart_key("thread-1", &spec_a, &chart_a);
        let key_b = super::handoff_chart_key("thread-1", &spec_b, &chart_b);
        let key_same_chart_diff_spec = super::handoff_chart_key("thread-1", &spec_b, &chart_a);
        let key_other_thread = super::handoff_chart_key("thread-2", &spec_a, &chart_a);

        assert_eq!(key_a1, key_a2);
        assert_ne!(key_a1, key_b);
        assert_ne!(key_a1, key_same_chart_diff_spec);
        assert_ne!(key_a1, key_other_thread);
    }
}
