//! Right-side Sources drawer displaying grouped source classes:
//! `Web Search` (with faviconed site rows), `Visualize`, and one entry per MCP server.

use std::collections::{HashMap, HashSet};

use rune::{Cursor, El, ScrollSpec, col, icon, row, spacer, text};
use rune_kit::Kit;

use crate::actions::{Action, ShellAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, PaneHeader, Tone, ToolbarButton};

use super::attachments::shared_waker_image_cache;
use super::favicons::{favicon_tile, get_favicon, normalize_favicon_domain};
use super::icons;
use super::markdown::is_allowed_external_url;
use super::model::{
    SourceDisplay, ToolSourceKind, classify_tool_source, extract_tool_urls, format_source_display,
};
use super::state::{CitationSource, ToolSourceEntry};

const FAVICON_SIZE: f32 = 20.0;

/// One display row inside the Web Search section, grouping duplicate bare redirect links per site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupedSource {
    pub display: SourceDisplay,
    pub favicon_domain: String,
    pub urls: Vec<String>,
}

/// Deduplicated, class-level summary of sources used during an assistant turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnSourcesSummary {
    pub has_web_search: bool,
    pub web_sites: Vec<GroupedSource>,
    pub web_link_count: usize,
    pub has_visualize: bool,
    pub mcp_servers: Vec<String>,
}

impl TurnSourcesSummary {
    pub fn is_empty(&self) -> bool {
        !self.has_web_search && !self.has_visualize && self.mcp_servers.is_empty()
    }

    pub fn chip_count(&self) -> usize {
        let web_count = if !self.web_sites.is_empty() {
            self.web_sites.len()
        } else if self.has_web_search {
            1
        } else {
            0
        };
        web_count + usize::from(self.has_visualize) + self.mcp_servers.len()
    }
}

/// Summarizes an assistant turn into `Web Search` (plus its cited/returned sites),
/// `Visualize`, and one deduplicated entry per MCP server.
pub fn summarize_turn_sources(
    message_citations: &[CitationSource],
    tools: &[ToolSourceEntry],
) -> TurnSourcesSummary {
    let mut web_urls: Vec<CitationSource> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut has_web_tool = false;
    let mut has_visualize = false;
    let mut mcp_servers: Vec<String> = Vec::new();
    let mut seen_mcp: HashSet<String> = HashSet::new();

    for src in message_citations {
        let url = src.url.trim();
        if url.is_empty() || !seen_urls.insert(url.to_string()) {
            continue;
        }
        web_urls.push(src.clone());
    }

    for tool in tools {
        match classify_tool_source(&tool.tool_name, &tool.input) {
            ToolSourceKind::WebSearch => {
                has_web_tool = true;
                for (url, title) in extract_tool_urls(tool.output.as_ref(), &tool.input) {
                    if !seen_urls.insert(url.clone()) {
                        continue;
                    }
                    web_urls.push(CitationSource {
                        url,
                        title,
                        domain: None,
                    });
                }
            }
            ToolSourceKind::Visualize => {
                has_visualize = true;
            }
            ToolSourceKind::Mcp { server } => {
                let key = server.to_ascii_lowercase();
                if seen_mcp.insert(key) {
                    mcp_servers.push(server);
                }
            }
            ToolSourceKind::Other => {}
        }
    }

    let web_link_count = web_urls.len();
    let web_sites = group_sources(&web_urls);
    let has_web_search = has_web_tool || !web_sites.is_empty();

    TurnSourcesSummary {
        has_web_search,
        web_sites,
        web_link_count,
        has_visualize,
        mcp_servers,
    }
}

/// Groups duplicate bare Google grounding redirect sources under one entry per site
/// while preserving every distinct article URL in original citation order.
pub fn group_sources(sources: &[CitationSource]) -> Vec<GroupedSource> {
    let mut grouped: Vec<GroupedSource> = Vec::new();
    let mut bare_index_by_key: HashMap<String, usize> = HashMap::new();

    for source in sources {
        let display = format_source_display(
            &source.url,
            source.title.as_deref(),
            source.domain.as_deref(),
        );
        let favicon_domain = display
            .secondary
            .as_deref()
            .and_then(normalize_favicon_domain)
            .or_else(|| normalize_favicon_domain(&display.primary))
            .or_else(|| normalize_favicon_domain(&source.url))
            .unwrap_or_else(|| display.primary.clone());

        let can_group_bare = display.is_redirect && display.secondary.is_none();
        if can_group_bare {
            let key = display.primary.to_ascii_lowercase();
            if let Some(&idx) = bare_index_by_key.get(&key) {
                if !grouped[idx].urls.contains(&source.url) {
                    grouped[idx].urls.push(source.url.clone());
                }
                continue;
            }
            bare_index_by_key.insert(key, grouped.len());
        }

        grouped.push(GroupedSource {
            display,
            favicon_domain,
            urls: vec![source.url.clone()],
        });
    }

    grouped
}

fn tool_class_row(
    k: &Kit,
    t: &ThemeTokens,
    key: String,
    glyph: &'static rune::Icon,
    label: String,
    accent: bool,
    badge: Option<&str>,
) -> El {
    let (tile_bg, tile_fg) = if accent {
        (Tone::Accent.fill(k, t), Tone::Accent.ink(t))
    } else {
        (t.fill_soft, t.text_muted)
    };
    let mut r = row()
        .key(key)
        .w_full()
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(8.0)
        .radius(layout::RADIUS_MD)
        .child(
            rune::el()
                .size(FAVICON_SIZE, FAVICON_SIZE)
                .shrink()
                .radius(6.0)
                .fill(tile_bg)
                .center()
                .child(icon(glyph, 12.0).color(tile_fg)),
        )
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(t.text_base)
                .truncate()
                .grow(1.0),
        );
    if let Some(b) = badge {
        r = r.child(base::soft_badge(k, t, b));
    }
    r
}

/// Builds the scrollable `Sources & Plugins` body (without outer header/width chrome)
/// for embedding inside the unified right-side tab panel.
pub fn build_sources_drawer_body(s: &AppState, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let state = s.chat_ui.active_sources_drawer.as_ref()?;
    let summary_data = summarize_turn_sources(&state.sources, &state.tools);
    if summary_data.is_empty() {
        return None;
    }

    let image_cache = shared_waker_image_cache(s.services.waker.as_ref());
    let waker = s.services.waker.as_ref();

    let mut list = col()
        .key("sources-drawer-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(layout::SPACE_SM)
        .py(layout::SPACE_SM)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    let mut extra_rows = Vec::new();
    if summary_data.has_visualize {
        extra_rows.push(tool_class_row(
            k,
            t,
            "sources-drawer-tool:visualize".to_string(),
            &icons::SPARKLES,
            "Visualize".to_string(),
            false,
            None,
        ));
    }
    for (idx, server) in summary_data.mcp_servers.iter().enumerate() {
        extra_rows.push(tool_class_row(
            k,
            t,
            format!("sources-drawer-tool:mcp:{idx}"),
            &icons::WRENCH,
            server.clone(),
            true,
            Some("MCP"),
        ));
    }
    if !extra_rows.is_empty() {
        list = list.children(base::hairline_separated(t, extra_rows));
        if summary_data.has_web_search {
            list = list.child(
                rune::el()
                    .w_full()
                    .px(layout::SPACE_SM)
                    .py(layout::SPACE_XS)
                    .child(base::hairline(t)),
            );
        }
    }

    if summary_data.has_web_search {
        let site_count = summary_data.web_sites.len();
        let mut ws_header = row()
            .key("sources-drawer-web-search")
            .w_full()
            .items_center()
            .gap(10.0)
            .px(10.0)
            .py(6.0)
            .child(
                rune::el()
                    .size(FAVICON_SIZE, FAVICON_SIZE)
                    .shrink()
                    .radius(6.0)
                    .fill(t.fill_soft)
                    .center()
                    .child(icon(&icons::GLOBE, 12.0).color(t.text_muted)),
            )
            .child(
                text("Web Search")
                    .font(k.ty.small_medium)
                    .color(t.text_base),
            );
        if site_count > 0 {
            let count_text = if site_count < summary_data.web_link_count {
                format!("{site_count} sites · {} links", summary_data.web_link_count)
            } else if site_count == 1 {
                "1 site".to_string()
            } else {
                format!("{site_count} sites")
            };
            ws_header = ws_header
                .child(spacer())
                .child(text(count_text).font(t.ui_small).color(t.text_faint));
        }
        list = list.child(ws_header);

        if !summary_data.web_sites.is_empty() {
            let mut web_rows = Vec::with_capacity(summary_data.web_sites.len());
            for (idx, group) in summary_data.web_sites.iter().enumerate() {
                let img = get_favicon(&group.favicon_domain, image_cache.as_deref(), waker, true);
                let tile = favicon_tile(k, t, &group.favicon_domain, FAVICON_SIZE, img);
                let primary_url = group.urls[0].clone();

                let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
                    text(group.display.primary.clone())
                        .font(k.ty.small_medium)
                        .color(t.text_base)
                        .wrap()
                        .max_lines(2)
                        .w_full(),
                );
                if let Some(sub) = &group.display.secondary {
                    text_col = text_col.child(
                        text(sub.clone())
                            .font(t.ui_small)
                            .color(t.text_muted)
                            .truncate()
                            .w_full(),
                    );
                }

                let mut item = row()
                    .key(format!("sources-drawer-row:{idx}"))
                    .w_full()
                    .items_center()
                    .gap(10.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(layout::RADIUS_MD)
                    .focusable(true)
                    .help(group.display.tooltip.clone());
                item = k.interactive_with(item, t.hover, t.pressed);
                if is_allowed_external_url(&primary_url) {
                    item = item
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState| {
                            s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                                primary_url.clone(),
                            )));
                        });
                }

                item = item.child(tile).child(text_col);
                if group.urls.len() > 1 {
                    let mut chips = row().items_center().gap(4.0).shrink();
                    for (link_idx, url) in group.urls.iter().enumerate() {
                        let open_url = url.clone();
                        let mut chip = row()
                            .key(format!("sources-drawer-row:{idx}:link:{link_idx}"))
                            .h(20.0)
                            .min_w(20.0)
                            .px(5.0)
                            .radius(layout::RADIUS_SM)
                            .fill(t.fill_soft)
                            .center()
                            .focusable(true)
                            .help(format!(
                                "Open {} (link {} of {})",
                                group.display.primary,
                                link_idx + 1,
                                group.urls.len()
                            ));
                        chip = k.interactive_with(chip, t.pressed, t.pressed);
                        if is_allowed_external_url(&open_url) {
                            chip =
                                chip.cursor(Cursor::Pointer)
                                    .on_press(move |s: &mut AppState| {
                                        s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                                            open_url.clone(),
                                        )));
                                    });
                        }
                        chips = chips.child(
                            chip.child(
                                text(format!("{}", link_idx + 1))
                                    .font(t.ui_small)
                                    .color(t.text_muted),
                            ),
                        );
                    }
                    item = item.child(chips);
                } else {
                    item = item.child(icon(&icons::EXTERNAL_LINK, 12.0).color(t.text_faint));
                }
                web_rows.push(item);
            }
            list = list.children(base::hairline_separated(t, web_rows));
        }
    }

    Some(list)
}

/// Builds the standalone trailing right-side Sources drawer (used by headless unit tests).
#[allow(dead_code)]
pub fn build_sources_drawer(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    chat_view_width: Option<f32>,
) -> Option<El> {
    if s.agent_viewer.is_some() {
        return None;
    }
    let list = build_sources_drawer_body(s, k, t)?;
    let overlay_w = chat_view_width
        .filter(|&w| w < 820.0)
        .map(|w| (w - 32.0).clamp(280.0, 360.0));

    let close_btn = ToolbarButton::new(k.glyph.close, "Close sources & plugins")
        .muted(true)
        .help("Close sources & plugins")
        .on_click(|s: &mut AppState| {
            s.chat_ui.active_sources_drawer = None;
        })
        .build(k, t)
        .key("sources-drawer-close");

    let header = PaneHeader::new("Sources & Plugins")
        .leading(icon(&icons::GLOBE, layout::ICON_SM).color(t.text_muted))
        .action(close_btn)
        .build(k, t);

    let mut drawer = col()
        .key("sources-drawer")
        .h_full()
        .min_h(0.0)
        .fill(if overlay_w.is_some() {
            t.popover_bg
        } else {
            t.panel_bg
        })
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_muted)
        .child(header)
        .child(list);

    drawer = if let Some(w) = overlay_w {
        drawer.w(w).border(1.0, t.border_strong)
    } else {
        drawer.w(320.0).min_w(280.0).max_w(380.0)
    };
    Some(drawer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ToolRunStatus;
    use serde_json::json;

    #[test]
    fn group_sources_collapses_duplicate_bare_redirects_and_keeps_titled_rows_separate() {
        let input = vec![
            CitationSource {
                url: "https://vertexaisearch.cloud.google.com/grounding-api-redirect/a".into(),
                title: Some("the-decoder.com".into()),
                domain: None,
            },
            CitationSource {
                url: "https://vertexaisearch.cloud.google.com/grounding-api-redirect/b".into(),
                title: Some("felloai.com".into()),
                domain: None,
            },
            CitationSource {
                url: "https://vertexaisearch.cloud.google.com/grounding-api-redirect/c".into(),
                title: Some("the-decoder.com".into()),
                domain: None,
            },
            CitationSource {
                url: "https://docs.rs/tokio".into(),
                title: Some("Tokio Docs".into()),
                domain: Some("docs.rs".into()),
            },
            CitationSource {
                url: "https://docs.rs/serde".into(),
                title: Some("Serde Docs".into()),
                domain: Some("docs.rs".into()),
            },
        ];

        let grouped = group_sources(&input);
        assert_eq!(grouped.len(), 4);
        assert_eq!(grouped[0].display.primary, "the-decoder.com");
        assert_eq!(grouped[0].urls.len(), 2);
        assert_eq!(grouped[1].display.primary, "felloai.com");
        assert_eq!(grouped[1].urls.len(), 1);
        assert_eq!(grouped[2].display.primary, "Tokio Docs");
        assert_eq!(grouped[3].display.primary, "Serde Docs");
    }

    #[test]
    fn summarize_turn_sources_dedupes_mcp_servers_keeps_only_web_search_visualize_and_mcp() {
        let tools = vec![
            ToolSourceEntry {
                id: "t-1".into(),
                tool_name: "mcp__gmail__read_message".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({}),
                output: None,
                error: None,
            },
            ToolSourceEntry {
                id: "t-2".into(),
                tool_name: "mcp__gmail__send_message".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({}),
                output: None,
                error: None,
            },
            ToolSourceEntry {
                id: "t-3".into(),
                tool_name: "bash".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({ "command": "ls" }),
                output: None,
                error: None,
            },
            ToolSourceEntry {
                id: "t-4".into(),
                tool_name: "html_render".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({ "title": "Chart" }),
                output: None,
                error: None,
            },
            ToolSourceEntry {
                id: "t-5".into(),
                tool_name: "html_preview".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({ "title": "Second Chart" }),
                output: None,
                error: None,
            },
            ToolSourceEntry {
                id: "t-6".into(),
                tool_name: "nativeWebSearch".into(),
                title: None,
                status: ToolRunStatus::Completed,
                input: json!({ "queries": ["test"] }),
                output: Some(
                    json!({ "results": [{ "title": "Example", "url": "https://example.com" }] }),
                ),
                error: None,
            },
        ];

        let summary = summarize_turn_sources(&[], &tools);
        assert!(summary.has_web_search);
        assert_eq!(summary.web_sites.len(), 1);
        assert!(summary.has_visualize);
        assert_eq!(summary.mcp_servers, vec!["Gmail".to_string()]);
        assert_eq!(summary.chip_count(), 3);
    }
}
