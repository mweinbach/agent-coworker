//! Focused, read-only report for a two-option handoff. Only an explicit visualization
//! reference is rendered as a figure; the option values themselves are always plain text.

use std::borrow::Cow;

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::Kit;
use serde_json::Value;

use super::ComparisonView;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, trace::BACK_CHEVRON};
use crate::views::chat::genui::{handoff, spec_str};
use crate::views::chat::visualization;

pub(crate) fn view(
    k: &Kit,
    t: &ThemeTokens,
    detail: &ComparisonView,
    cache: Option<&rune::ImageCache>,
) -> El {
    let spec = detail.spec.as_ref();
    let workspace = detail.workspace_id.as_deref();
    let mut report = col()
        .w_full()
        .min_w(0.0)
        .max_w(layout::TRANSCRIPT_MAX_WIDTH)
        .gap(layout::SPACE_XL)
        .child(
            section().child(eyebrow(t, "COMPARISON BRIEF")).child(
                text(spec_str(spec, "title").unwrap_or("Comparison").to_owned())
                    .font(t.display)
                    .color(t.text_base)
                    .wrap_anywhere()
                    .selectable(true)
                    .role("heading")
                    .level(1),
            ),
        );

    if let Some(summary) = spec_str(spec, "summary") {
        report = report.child(
            section()
                .pl(layout::SPACE_LG)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.accent)
                .child(eyebrow(t, "Agent summary"))
                .child(body(t, summary).font(t.body_lg)),
        );
    }
    if let Some(id) = spec_str(spec, "visualization") {
        report = report.child(visualization::embed(
            t,
            id,
            detail.workspace_path.as_deref(),
            cache,
        ));
    }
    report = report.child(criteria(k, t, detail));

    if let Some(question) = spec_str(spec, "question") {
        report = report.child(base::soft_well(
            t,
            section()
                .padding(layout::SPACE_LG)
                .child(heading(t, "Open question"))
                .child(body(t, question)),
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
        .on_press(ComparisonView::close)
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

// A zero basis keeps long content from borrowing width from the other option. Always
// use the same column geometry in the legend and in every pair, even after filtering.
fn columns(left: El, right: El) -> El {
    let cell = |content| col().w(0.0).min_w(0.0).grow(1.0).child(content);
    row()
        .w_full()
        .min_w(0.0)
        .gap(layout::SPACE_LG)
        .child(cell(left))
        .child(cell(right))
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
    let legend = |label: &str, name: &str| {
        col()
            .min_w(0.0)
            .gap(layout::SPACE_XS)
            .child(eyebrow(t, label))
            .child(body(t, name).font(t.title_sm))
    };
    let mut table = col().w_full().min_w(0.0).child(
        columns(
            legend("Option A", options[0]),
            legend("Option B", options[1]),
        )
        .padding(layout::SPACE_LG)
        .fill(t.fill_soft),
    );
    let mut visible = 0;
    for (i, r) in rows.into_iter().flatten().enumerate() {
        let [left, right] = ["left", "right"].map(|key| value_text(r.get(key)));
        if detail.differences_only && left == right {
            continue;
        }
        visible += 1;
        let cell = |name: &str, value: Option<Cow<'_, str>>| {
            let label = match value {
                Some(value) => body(t, value),
                None => body(t, "Not provided").color(t.text_muted),
            };
            col()
                .min_w(0.0)
                .role("group")
                .label(name.to_owned())
                .child(label)
        };
        table = table.child(
            section()
                .key(format!("comparison:criterion:{i}"))
                .padding(layout::SPACE_LG)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
                .child(
                    body(t, spec_str(r, "criterion").unwrap_or("Unnamed criterion"))
                        .font(t.label)
                        .color(t.text_muted)
                        .role("heading")
                        .level(3),
                )
                .child(columns(cell(options[0], left), cell(options[1], right))),
        );
    }
    if visible == 0 {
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
                .items_center()
                .gap(layout::SPACE_SM)
                .child(heading(t, "Criteria").grow(1.0).min_w(0.0))
                .child(toggle),
        )
        .child(base::content_card(t, table))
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
}
