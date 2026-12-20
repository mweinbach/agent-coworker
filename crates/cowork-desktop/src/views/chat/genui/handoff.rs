//! Agent-authored handoffs are plain text and local file references, not executable Markdown.

use std::sync::Arc;

use rune::{El, col, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

use super::{icons, spec_str};
use crate::actions::{Action, NativeAction};
use crate::theme::{ThemeTokens, layout};
use crate::views::base;
use crate::views::chat::comparison::ComparisonView;

pub(super) fn render(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    workspace_id: Option<&str>,
) -> El {
    let mut card = col()
        .key(format!("{key}:ui-handoff"))
        .w_full()
        .min_w(0.0)
        .padding(layout::SPACE_LG)
        .gap(layout::SPACE_MD)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(layout::SPACE_MD)
                .child(super::title_icon(
                    k,
                    t,
                    base::Tone::Accent,
                    &icons::FILE_TEXT,
                ))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(caption(t, "Agent handoff"))
                        .child(
                            text(
                                spec_str(spec, "title")
                                    .unwrap_or("Untitled handoff")
                                    .to_owned(),
                            )
                            .font(t.title)
                            .color(t.text_base)
                            .role("heading")
                            .wrap_anywhere(),
                        ),
                ),
        )
        .child(body(
            t,
            spec_str(spec, "summary").unwrap_or("No summary provided."),
        ));
    if let Some(rows) = spec.get("comparison").and_then(Value::as_array)
        && !rows.is_empty()
        && let Some([left, right]) = spec.get("options").and_then(option_names)
        && rows.iter().all(|r| spec_str(r, "criterion").is_some())
    {
        let n = rows.len();
        let unit = if n == 1 { "criterion" } else { "criteria" };
        let spec = Arc::new(spec.clone());
        let workspace_id = workspace_id.map(str::to_owned);
        let open = base::primary_button("Open comparison")
            .on_press(move |s: &mut crate::state::AppState, tx: &mut rune::Tx| {
                ComparisonView::open(s, Arc::clone(&spec), workspace_id.clone());
                tx.settle();
            })
            .build(k)
            .key(format!("{key}:open-comparison"));
        let footer = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(layout::SPACE_MD)
            .child(
                col()
                    .min_w(166.0)
                    .grow(1.0)
                    .gap(2.0)
                    .child(body(t, &format!("{left} vs. {right}")).font(t.title_sm))
                    .child(caption(t, &format!("{n} {unit}"))),
            )
            .child(open);
        return base::content_card(t, card.child(base::hairline(t)).child(footer));
    }

    if let Some(file) = spec.get("artifact").filter(|v| !v.is_null()) {
        card = card.child(section(t, "Deliverable").child(base::soft_well(
            t,
            file_row(k, t, file, workspace_id).key(format!("{key}:artifact")),
        )));
    }
    if let Some(rows) = spec.get("comparison").filter(|v| !v.is_null())
        && !rows.as_array().is_some_and(Vec::is_empty)
    {
        card = card.child(section(t, "Comparison").child(comparison(t, rows, spec.get("options"))));
    }
    if let Some(files) = spec.get("sources").filter(|v| !v.is_null()) {
        match files.as_array() {
            Some(files) if !files.is_empty() => {
                let rows = files.iter().enumerate().map(|(i, file)| {
                    file_row(k, t, file, workspace_id).key(format!("{key}:source:{i}"))
                });
                card = card.child(section(t, "Cited files").child(base::setting_group(t, rows)));
            }
            None => card = card.child(caption(t, "The cited file list could not be read.")),
            _ => {}
        }
    }
    if let Some(question) = spec_str(spec, "question") {
        card = card
            .child(base::hairline(t))
            .child(section(t, "Open question").child(body(t, question)));
    }
    base::content_card(t, card)
}

fn caption(t: &ThemeTokens, s: &str) -> El {
    text(s.to_owned())
        .font(t.caption)
        .color(t.text_muted)
        .wrap_anywhere()
}

fn body(t: &ThemeTokens, s: &str) -> El {
    text(s.to_owned())
        .font(t.body)
        .color(t.text_base)
        .wrap_anywhere()
}

fn section(t: &ThemeTokens, name: &str) -> El {
    col().w_full().min_w(0.0).gap(layout::SPACE_XS).child(
        text(name.to_owned())
            .font(t.label)
            .color(t.text_muted)
            .role("heading"),
    )
}

// Accept portable workspace-relative filenames only. In particular, never interpret a
// model-supplied path as a URI, drive prefix, UNC path, or parent traversal on any host.
// This is a view-time syntax check, not authorization: the native preview reader resolves
// the workspace and checks containment and symlinks afresh when the user activates the row.
pub(super) fn relative_file(path: &str) -> Option<&str> {
    let path = path.trim_start_matches("./");
    let mut parts = path.split(std::path::is_separator);
    let filename = parts.next_back()?;
    (!matches!(filename, "" | "." | "..")
        && !parts.any(|p| matches!(p, "" | ".."))
        && !path.contains(':')
        && (cfg!(windows) || !path.contains('\\'))
        && !path.chars().any(char::is_control))
    .then_some(path)
}

pub(crate) fn file_row(k: &Kit, t: &ThemeTokens, file: &Value, workspace_id: Option<&str>) -> El {
    workspace_file_row(k, t, file, workspace_id, spec_str(file, "label"))
}

/// Use the file path, not an agent-authored action label such as “Open comparison”.
pub(crate) fn preview_file_row(
    k: &Kit,
    t: &ThemeTokens,
    file: &Value,
    workspace_id: Option<&str>,
) -> El {
    workspace_file_row(k, t, file, workspace_id, None)
}

fn workspace_file_row(
    k: &Kit,
    t: &ThemeTokens,
    file: &Value,
    workspace_id: Option<&str>,
    label: Option<&str>,
) -> El {
    let path = spec_str(file, "path").and_then(relative_file);
    let mut item = base::ListRow::new(label.or(path).unwrap_or("File reference"))
        .leading(icon(&icons::FILE_TEXT, layout::ICON_SM).color(t.text_muted));
    match (path, workspace_id) {
        (Some(path), Some(ws)) => {
            if label.is_some_and(|name| name != path) {
                item = item.subtitle(path);
            }
            let path = path.to_owned();
            let ws = ws.to_owned();
            item = item
                .trailing(base::Trailing::Detail("Preview".into()))
                .trailing(base::Trailing::Chevron)
                .on_click(move |s| {
                    s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                        workspace_id: ws.clone(),
                        path: path.clone(),
                    }));
                });
        }
        (None, _) => {
            item = item.subtitle("Preview unavailable: expected a workspace-relative file path.")
        }
        (_, None) => item = item.subtitle("Preview unavailable: this chat has no workspace."),
    }
    item.build(k, t)
}

pub(crate) fn option_names(options: &Value) -> Option<[&str; 2]> {
    let [left, right] = options.as_array()?.as_slice() else {
        return None;
    };
    let [left, right] = [left.as_str()?.trim(), right.as_str()?.trim()];
    (!left.is_empty() && !right.is_empty()).then_some([left, right])
}

fn comparison(t: &ThemeTokens, rows: &Value, options: Option<&Value>) -> El {
    let Some(rows) = rows.as_array() else {
        return caption(t, "Comparison rows could not be read.");
    };
    let Some([left, right]) = options.and_then(option_names) else {
        return caption(t, "Comparison unavailable: two option names are needed.");
    };
    let header = comparison_row(t, ["Criterion", left, right], true);
    let rows = rows.iter().map(|r| {
        if let Some(criterion) = spec_str(r, "criterion") {
            comparison_row(
                t,
                [
                    criterion,
                    spec_str(r, "left").unwrap_or("Not provided"),
                    spec_str(r, "right").unwrap_or("Not provided"),
                ],
                false,
            )
        } else {
            caption(t, "A comparison row is missing its criterion.").py(layout::SPACE_XS)
        }
    });
    base::setting_group(t, std::iter::once(header).chain(rows))
}

fn comparison_row(t: &ThemeTokens, values: [&str; 3], header: bool) -> El {
    let mut r = row()
        .w_full()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_SM)
        .py(layout::SPACE_XS);
    if header {
        r = base::soft_well(t, r);
    }
    for value in values {
        let cell = text(value.to_owned())
            .font(if header { t.label } else { t.body })
            .color(t.text_base)
            .wrap();
        // Zero basis prevents long values from pushing adjacent columns out of alignment.
        r = r.child(col().w(0.0).min_w(0.0).grow(1.0).child(cell));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::NativeCommand;
    use crate::router::NavigationPatch;
    use crate::state::{AppState, FeedMessageRole, ThreadRecord, WorkspaceRecord};
    use rune::{Cx, Env, Runtime};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn handoff_rejects_nonportable_and_escaping_file_references() {
        for path in [
            "/tmp/notes.txt",
            "../other.txt",
            "nested/../other.txt",
            "././/other.txt",
            "https://example.org/proposal.pdf",
            "file:///tmp/notes.txt",
            "data:text/plain,private",
            r"C:\notes.txt",
            r"\\share\notes.txt",
            r"nested\..\other.txt",
            "notes\0.txt",
        ] {
            assert!(relative_file(path).is_none(), "{path:?}");
        }
        assert_eq!(relative_file("./Q1/报价 1.txt"), Some("Q1/报价 1.txt"));
    }

    #[test]
    fn handoff_file_rows_request_only_the_clicked_workspace_previews() {
        fn root(s: &AppState, cx: &mut Cx<AppState>) -> El {
            let (k, _) = crate::theme::build_kit(false, false, false);
            crate::views::chat::view(s, cx, &k).content
        }

        fn click(rt: &mut Runtime<AppState>, key: &str) {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            let [x, y, w, h] = el.rect;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            // These replace content in the same location. Even on the first frame,
            // the outgoing prose or prices must not paint over the incoming labels.
            if matches!(key, OPEN | "comparison-back" | "comparison-filter") {
                assert!(
                    !rt.elements().iter().any(|e| e.exiting && e.text.is_some()),
                    "{key}"
                );
            }
            rt.settle_all();
            rt.frame(0.0);
        }

        fn shows(rt: &Runtime<AppState>, value: &str) -> bool {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(value))
        }

        const OPEN: &str = "msg:reply:ui:0:open-comparison";
        let spec = json!({
            "type": "handoff", "title": "Quotes", "summary": "Both quotes include shipping.",
            "artifact": {"label": "Open comparison", "path": "review/Comparison.csv"},
            "sources": [
                {"label": "Blocked", "path": "../other.txt"},
                {"label": "Supplier terms", "path": "Quote B.txt"}
            ],
            "options": ["A", "B"],
            "comparison": [
                {"criterion": "Renewal", "left": "Annual"},
                {"criterion": "Shipping", "left": "Included", "right": "Included"}
            ],
            "question": "Is the **second quote** renewable?"
        });

        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::default();
        state.workspaces.push(WorkspaceRecord::new(
            "quoted",
            "Quoted",
            dir.path().to_str().unwrap(),
            1,
        ));
        state.threads.push(ThreadRecord {
            id: "quotes".into(),
            workspace_id: "quoted".into(),
            ..Default::default()
        });
        let thread = state
            .thread_runtime_by_id
            .entry("quotes".into())
            .or_default();
        thread.hydrated = true;
        thread.feed.push(crate::demo_text(
            "reply",
            FeedMessageRole::Assistant,
            &format!("```ui\n{spec}\n```"),
            1,
        ));
        thread.sync_item_revs();
        state.nav.update(NavigationPatch {
            active_thread_id: Some(Some("quotes".into())),
            ..Default::default()
        });

        let mut rt = Runtime::new(state, root, (900.0, 1600.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.016);
        assert!(shows(&rt, "Both quotes include shipping."));
        assert!(!shows(&rt, "Not provided"));
        click(&mut rt, OPEN);
        assert!(shows(&rt, "Not provided"));
        assert!(shows(&rt, "Is the **second quote** renewable?"));
        assert!(shows(&rt, "Shipping"));
        assert!(!shows(&rt, "Open comparison"));
        click(&mut rt, "comparison-filter");
        assert!(!shows(&rt, "Shipping"));
        assert!(shows(&rt, "Not provided"));

        for (key, enabled) in [
            ("comparison:source:0", false),
            ("comparison:artifact", true),
            ("comparison:source:1", true),
        ] {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap();
            assert_eq!(el.focusable, enabled);
            let before = rt.state.services.emitted_native_commands.len();
            click(&mut rt, key);
            if !enabled {
                assert_eq!(rt.state.services.emitted_native_commands.len(), before);
            }
        }
        let requests: Vec<_> = rt
            .state
            .services
            .emitted_native_commands
            .iter()
            .filter_map(|cmd| match cmd {
                NativeCommand::ReadFilePreview {
                    workspace_id, path, ..
                } => Some((workspace_id.as_str(), Path::new(path))),
                _ => None,
            })
            .collect();
        assert_eq!(
            requests,
            [
                ("quoted", dir.path().join("review/Comparison.csv").as_path()),
                ("quoted", dir.path().join("Quote B.txt").as_path()),
            ]
        );
        click(&mut rt, "comparison-back");
        assert!(shows(&rt, "Both quotes include shipping."));
        assert!(rt.find(OPEN).is_some());
        assert!(!shows(&rt, "Not provided"));
    }
}
