//! The filmstrip and the saved slide use the previewer's existing image cache.
//! Text editing and navigation do not start a new Office rendering job.
use std::borrow::Cow;

use cowork_protocol::office::OfficeRect;
use rune::{Cursor, El, Key, ScrollSpec, TextStyle, col, el, memo, row, text};
use rune_kit::Kit;

use super::{OfficeEditor, move_page, select_block, select_page};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{ToolbarButton, hairline};
use crate::views::chat::icons::{ARROW_DOWN, ARROW_UP};
use crate::views::preview::{PresentationPreviewData, presentation};
use crate::views::shell::icons::{ARROW_LEFT, ARROW_RIGHT};

fn current_deck(s: &AppState) -> Option<&PresentationPreviewData> {
    let ed = s.preview_ui.office.as_deref()?;
    let file = s.active_file_preview.as_ref()?;
    // An external change may have refreshed the picture without updating our
    // unsaved text. The text outline stays usable until the user reloads.
    if ed.stale || ed.path != file.path || ed.workspace != file.workspace_id {
        return None;
    }
    file.presentation.as_deref()
}

fn controls(ed: &OfficeEditor, status: &str, k: &Kit, t: &ThemeTokens) -> El {
    let page = ed.page;
    let count = ed.order.len();
    let first = page == 0;
    let last = page + 1 >= count;
    row()
        .key("office-slide-controls")
        .w_full()
        .center_y()
        .px(6.0)
        .h(36.0)
        .child(
            ToolbarButton::new(&ARROW_LEFT, "Previous slide")
                .disabled(first)
                .on_click_tx(move |s, tx| select_page(s, page.saturating_sub(1), tx))
                .build(k, t)
                .key("office-slide-prev"),
        )
        .child(
            text(format!("{} / {count}", page + 1))
                .font(t.label)
                .color(t.text_base),
        )
        .child(
            ToolbarButton::new(&ARROW_RIGHT, "Next slide")
                .disabled(last)
                .on_click_tx(move |s, tx| select_page(s, page + 1, tx))
                .build(k, t)
                .key("office-slide-next"),
        )
        .child(
            text(status)
                .font(t.caption)
                .color(t.text_muted)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(
            ToolbarButton::new(&ARROW_UP, "Move slide earlier")
                .shortcut("alt+up")
                .disabled(first || ed.busy())
                .on_click_tx(|s, tx| move_page(s, -1, tx))
                .build(k, t)
                .key("office-slide-move-up"),
        )
        .child(
            ToolbarButton::new(&ARROW_DOWN, "Move slide later")
                .shortcut("alt+down")
                .disabled(last || ed.busy())
                .on_click_tx(|s, tx| move_page(s, 1, tx))
                .build(k, t)
                .key("office-slide-move-down"),
        )
}

// Keep text layout proportional to what can be seen, even in large imported decks.
const MAX_STAGE_BLOCKS: usize = 128;
const MAX_SHAPE_CHARS: usize = 384;
const DRAFT_ASPECT: f32 = 16.0 / 9.0;

fn is_note(ed: &OfficeEditor, i: usize) -> bool {
    ed.blocks[i].label == "Notes" || ed.blocks[i].id.starts_with('n')
}

fn visible_blocks(ed: &OfficeEditor, source: usize) -> impl Iterator<Item = usize> + '_ {
    ed.pages
        .get(source)
        .into_iter()
        .flatten()
        .copied()
        .take(MAX_STAGE_BLOCKS)
        .filter(|&i| !is_note(ed, i))
}

// Prefer explicit title placeholders. Free-form decks often use just text
// boxes, with a large heading below a smaller section marker or slide number.
fn title_block(ed: &OfficeEditor, source: usize) -> Option<usize> {
    let mut first = None;
    let mut best = None;
    let mut height = 0.0;
    for i in visible_blocks(ed, source) {
        if ed.text(i).is_empty() {
            continue;
        }
        let block = &ed.blocks[i];
        if block.label == "Title" {
            return Some(i);
        }
        first.get_or_insert(i);
        if let Some(rect) = block.rect
            && rect.y < 0.42
            && rect.width > 0.25
            && rect.height > height
            && rect.height <= 0.4
        {
            best = Some(i);
            height = rect.height;
        }
    }
    best.or(first)
}

fn thumb_title(ed: &OfficeEditor, source: usize) -> String {
    title_block(ed, source)
        .map(|i| {
            ed.text(i)
                .chars()
                .take(64)
                .collect::<String>()
                .replace(['\n', '\r'], " ")
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Slide".to_string())
}

fn strip(s: &AppState, ed: &OfficeEditor, ready: u64, k: &Kit, t: &ThemeTokens) -> El {
    fn thumb_key(_: &AppState, page: usize) -> Cow<'_, str> {
        Cow::Owned(format!("office-slide-thumb-{page}"))
    }
    let theme = presentation::presentation_theme_sig(s, t);
    let tokens = *t;
    let tile = move |s: &AppState, page: usize| {
        let Some(ed) = s.preview_ui.office.as_deref() else {
            return el();
        };
        let Some(&source) = ed.order.get(page) else {
            return el();
        };
        let pres = current_deck(s);
        let slide = pres.and_then(|deck| deck.slides.get(source));
        let image = slide.map(|item| presentation::uri_fingerprint(&item.png_base64));
        let active = page == ed.page;
        let text_only = presentation::is_text_only_rendering_mode(
            pres.and_then(|p| p.rendering_mode.as_deref()),
        );
        let t = &tokens;
        let title = thumb_title(ed, source);
        let version = (
            &title,
            theme,
            image,
            source,
            ready,
            text_only,
            active,
            ed.order.len(),
        );
        memo(format!("office-slide-thumb-{page}"), version, || {
            let mut item = row()
                .center_y()
                .w_full()
                .h(54.0)
                .gap(3.0)
                .px(4.0)
                .radius(5.0)
                .motion(s.motion_tokens().effects.fast)
                .frame_motion(rune::Anim::INSTANT)
                .border(1.5, t.accent.alpha(if active { 1.0 } else { 0.0 }))
                .fill(if active { t.nav_selected } else { t.panel_bg })
                .hover_fill(if active {
                    t.nav_selected_hover
                } else {
                    t.hover
                })
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .checked(active)
                .label(format!(
                    "Slide {} of {} · {title}",
                    page + 1,
                    ed.order.len()
                ))
                .help(title.clone())
                .position_in_set(page + 1, ed.order.len())
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| select_page(s, page, tx));
            let number = text(format!("{}", page + 1))
                .font(t.caption)
                .color(if active { t.accent } else { t.text_muted });
            if let Some(slide) = slide.filter(|_| !text_only) {
                let visual =
                    presentation::decode_slide_visual(s, &slide.png_base64, 200.0, text_only);
                if visual.pixels.is_some() || visual.text_overlay.is_some() {
                    let ratio = presentation::visual_aspect_ratio(&visual);
                    item =
                        item.child(number)
                            .child(el().grow(1.0).min_w(0.0).h(44.0).center().child(
                                el().aspect_fit(ratio).child(
                                    presentation::render_slide_frame_with_visual(
                                        &visual, None, 64.0, true, t,
                                    ),
                                ),
                            ));
                    return item;
                }
            }
            item.child(number).child(
                text(title.as_str())
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .max_lines(2)
                    .font(t.caption)
                    .color(if active { t.text_base } else { t.text_muted }),
            )
        })
    };

    k.scroll_bar(
        col()
            .key("office-slide-list")
            .w(96.0)
            .h_full()
            .min_h(0.0)
            .fill(t.panel_bg)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .on_layout_tx(|s: &mut AppState, _, tx| {
                if let Some(ed) = s.preview_ui.office.as_deref() {
                    tx.scroll_into_view_in(
                        "office-slide-list",
                        format!("office-slide-thumb-{}", ed.page),
                    );
                }
                tx.live_only();
            })
            .child(
                col()
                    .key("office-slide-thumbs")
                    .w_full()
                    .padding(5.0)
                    .gap(4.0)
                    .growth(s.motion_tokens().growth_spec())
                    .virtual_rows(ed.order.len(), 54.0, thumb_key, tile)
                    .virtual_overscan(0.5, 0.25),
            ),
    )
}

// Use fractional layout inside the actual letterboxed image. The outer box
// runs from the top left to the shape's bottom right. The target sits at its
// far corner. Both resize in the same frame as the slide, without measuring
// the window, writing to application state or scheduling a second commit.
fn shape_bounds(rect: OfficeRect) -> Option<[f32; 4]> {
    let x = rect.x.max(0.0);
    let y = rect.y.max(0.0);
    let right = (rect.x + rect.width).min(1.0);
    let bottom = (rect.y + rect.height).min(1.0);
    if ![rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|n| n.is_finite())
        || right <= x
        || bottom <= y
    {
        return None;
    }
    Some([
        right as f32,
        bottom as f32,
        ((right - x) / right) as f32,
        ((bottom - y) / bottom) as f32,
    ])
}

fn hit_area([right, bottom, width, height]: [f32; 4], target: El) -> El {
    el().absolute(0.0, 0.0)
        .w_frac(right)
        .h_frac(bottom)
        .items_end()
        .justify_end()
        .child(target.w_frac(width).h_frac(height))
}

fn shape_text(ed: &OfficeEditor, indices: &[usize]) -> String {
    indices
        .iter()
        .copied()
        .enumerate()
        .flat_map(|(pos, i)| {
            (pos > 0)
                .then_some('\n')
                .into_iter()
                .chain(ed.text(i).chars())
        })
        .take(MAX_SHAPE_CHARS)
        .collect()
}

fn native_text(
    ed: &OfficeEditor,
    group: &[usize],
    rect: OfficeRect,
    width: f32,
    heading: bool,
    t: &ThemeTokens,
) -> El {
    let title = heading || ed.blocks[group[0]].label == "Title";
    let height = width / DRAFT_ASPECT * rect.height as f32;
    let value = shape_text(ed, group);
    let size = if title {
        (width * 0.05).min(21.)
    } else {
        (width * 0.030).min(14.)
    };
    let size = size.min(height * 0.80).max(6.);
    let max_lines = (height / (size * 1.12)).floor().clamp(1., 8.) as usize;
    let bold = title || ed.blocks[group[0]].bold;
    text(value)
        .w_full()
        .min_w(0.)
        .wrap()
        .max_lines(max_lines)
        .font(TextStyle::new(size, if bold { 650. } else { 420. }).lh(size * 1.12))
        .color(if title { t.accent } else { t.text_base })
}

fn hotspots(mut frame: El, ed: &OfficeEditor, draft_width: Option<f32>, t: &ThemeTokens) -> El {
    let mut blocks = ed.page_blocks();
    let title = draft_width.and_then(|_| title_block(ed, ed.order[ed.page]));
    if draft_width.is_some() {
        blocks = &blocks[..blocks.len().min(MAX_STAGE_BLOCKS)];
    }
    while let Some((&first, rest)) = blocks.split_first() {
        let Some(rect) = ed.blocks[first].rect.filter(|_| !is_note(ed, first)) else {
            blocks = rest;
            continue;
        };
        // One text box can hold several paragraphs. Avoid stacking identical
        // hit targets and let an already-selected paragraph retain its caret.
        let count = 1 + rest
            .iter()
            .take_while(|&&i| ed.blocks[i].rect == Some(rect) && !is_note(ed, i))
            .count();
        let (group, rest) = blocks.split_at(count);
        blocks = rest;
        let Some(bounds) = shape_bounds(rect) else {
            continue;
        };
        let active = group.contains(&ed.selected);
        let index = if active { ed.selected } else { first };
        let label = format!("Edit {}", ed.blocks[index].label);
        let mut target = el()
            .key(format!("office-slide-shape-{index}"))
            .role("button")
            .label(label.clone())
            .help(label)
            .cursor(Cursor::Text)
            .radius(2.0)
            .border(1.5, t.accent.alpha(if active { 1.0 } else { 0.0 }))
            .fill(t.accent.alpha(if active { 0.08 } else { 0.0 }))
            .hover_fill(t.accent.alpha(0.13))
            .hover_border(t.accent)
            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| select_block(s, index, tx));
        if let Some(width) = draft_width {
            let heading = title.is_some_and(|i| group.contains(&i));
            target = target
                .clip_rounded(2.)
                .child(native_text(ed, group, rect, width, heading, t));
        }
        frame = frame.child(hit_area(bounds, target));
    }
    frame
}

fn outline(ed: &OfficeEditor, t: &ThemeTokens) -> El {
    let mut list = col().w_full().min_h(0.0).gap(3.0);
    let source = ed.order[ed.page];
    let title = title_block(ed, source);
    for index in visible_blocks(ed, source).take(5) {
        let value = ed.text(index);
        let label = &ed.blocks[index].label;
        let line = if value.is_empty() {
            label.as_str()
        } else {
            value
        };
        list = list.child(
            el().w_full()
                .radius(4.0)
                .px(6.0)
                .py(3.0)
                .cursor(Cursor::Text)
                .role("button")
                .label(format!("Edit {label}"))
                .fill(if ed.selected == index {
                    t.nav_selected
                } else {
                    t.panel_bg
                })
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| select_block(s, index, tx))
                .child(
                    text(line.chars().take(128).collect::<String>())
                        .w_full()
                        .truncate()
                        .font(if title == Some(index) {
                            t.title_sm
                        } else {
                            t.ui_small
                        })
                        .color(t.text_base),
                ),
        );
    }
    if visible_blocks(ed, source).next().is_none() {
        list = list.child(
            text("No editable text on this slide")
                .font(t.caption)
                .color(t.text_muted)
                .wrap(),
        );
    }
    list.key("office-slide-outline")
        .fill(t.panel_bg)
        .shrink()
        .radius(5.0)
        .padding(8.0)
        .clip_rounded(5.0)
}

pub(super) fn stage(s: &AppState, editor: &OfficeEditor, k: &Kit, t: &ThemeTokens) -> El {
    let Some(&source) = editor.order.get(editor.page) else {
        return el();
    };
    let ready = presentation::poll_pending_slide_visuals(s);
    let pres = current_deck(s);
    let text_only =
        presentation::is_text_only_rendering_mode(pres.and_then(|p| p.rendering_mode.as_deref()));
    let slide = pres.and_then(|p| p.slides.get(source));
    let mut status = "Text outline";
    let image = slide.filter(|_| !text_only).and_then(|slide| {
        let visual = presentation::decode_slide_visual(s, &slide.png_base64, 900.0, false);
        if visual.loading {
            status = "Rendering slide…";
        }
        visual.pixels.as_ref()?;
        status = if editor.dirty() {
            "Saved preview"
        } else {
            "Slide preview"
        };
        // The saved shapes are unchanged during typing. The slide and all its
        // targets are rebuilt only when a different block, page or revision
        // becomes active or when the renderer produces a new picture.
        let version = (
            editor.version.as_ref().map(|v| &v.fingerprint),
            &editor.path,
            source,
            editor.selected,
            presentation::uri_fingerprint(&slide.png_base64),
            presentation::presentation_theme_sig(s, t),
        );
        Some(memo("office-slide-image", version, || {
            let ratio = presentation::visual_aspect_ratio(&visual);
            let frame = el()
                .aspect_fit(ratio)
                .child(presentation::render_slide_frame_with_visual(
                    &visual, None, 600.0, false, t,
                ));
            hotspots(frame, editor, None, t)
        }))
    });
    let content = image.unwrap_or_else(|| {
        if !visible_blocks(editor, source)
            .any(|i| editor.blocks[i].rect.and_then(shape_bounds).is_some())
        {
            return outline(editor, t);
        }
        status = "Simplified layout";
        let rail = if editor.order.len() > 1 { 96. } else { 0. };
        let width =
            (s.preview_ui.presentation_width.unwrap_or(500.) - rail - 20.).clamp(180., 540.);
        let frame = el()
            .key("office-slide-draft")
            .aspect_fit(DRAFT_ASPECT)
            .fill(t.panel_bg)
            .radius(4.)
            .border(1., t.border_muted)
            .clip_rounded(4.);
        hotspots(frame, editor, Some(width), t)
    });
    let mut body = row()
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .shrink()
        .clip_rounded(0.0)
        .fill(t.sidebar_bg);
    if editor.order.len() > 1 {
        body = body.child(strip(s, editor, ready, k, t));
    }
    body = body.child(
        el().grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .padding(10.0)
            .center()
            .child(content),
    );
    col()
        .key("office-slide-stage")
        .on_layout_tx(|s: &mut AppState, rect, tx| {
            let width = rect[2];
            // The user can resize or maximize the preview while editing.
            // Coalesce sub-pixel changes during a split-pane drag.
            if width > 0.
                && s.preview_ui
                    .presentation_width
                    .is_none_or(|w| (w - width).abs() >= 4.)
            {
                s.preview_ui.presentation_width = Some(width);
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .w_full()
        .h_frac(0.44)
        .max_h(360.0)
        .min_h(112.0)
        .shrink()
        .focusable(true)
        .label("Slide navigator")
        .on_key(|s: &mut AppState, ev, tx| {
            let Some(ed) = s.preview_ui.office.as_deref() else {
                return false;
            };
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.shift || ed.order.is_empty() {
                return false;
            }
            if ev.mods.alt {
                match ev.key {
                    Key::Up if !ed.busy() && ed.page > 0 => move_page(s, -1, tx),
                    Key::Down if !ed.busy() && ed.page + 1 < ed.order.len() => move_page(s, 1, tx),
                    _ => return false,
                }
            } else {
                let last = ed.order.len() - 1;
                let target = match ev.key {
                    Key::Up | Key::Left | Key::PageUp => ed.page.saturating_sub(1),
                    Key::Down | Key::Right | Key::PageDown => (ed.page + 1).min(last),
                    Key::Home => 0,
                    Key::End => last,
                    _ => return false,
                };
                select_page(s, target, tx);
            }
            true
        })
        .child(body)
        .child(hairline(t))
        .child(controls(editor, status, k, t))
        .child(hairline(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_reorders_slides_without_losing_shape_targets_or_rerendering() {
        use crate::state::FilePreviewState;
        use crate::views::preview::{PresentationSlideData, tests::encode_png_slide_data_url};
        use cowork_protocol::office::OfficeBlock;

        fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(cx.system_dark(), false, false);
            let ed = s.preview_ui.office.as_deref().unwrap();
            col()
                .w_full()
                .h_full()
                .child(stage(s, ed, &k, &t))
                .child(el().key("office-body").grow(1.0))
        }

        let slides = [[40, 65, 80], [10, 155, 195]]
            .into_iter()
            .map(|color| PresentationSlideData {
                png_base64: encode_png_slide_data_url(160, 90, color),
                ..Default::default()
            })
            .collect();
        let mut s = AppState {
            scene_mode: true,
            active_file_preview: Some(FilePreviewState {
                presentation: Some(Box::new(PresentationPreviewData {
                    slides,
                    ..Default::default()
                })),
                ..Default::default()
            }),
            ..Default::default()
        };
        let shape = |page, y| OfficeBlock {
            page,
            rect: Some(OfficeRect {
                x: 0.1,
                y,
                width: 0.8,
                height: 0.25,
            }),
            ..Default::default()
        };
        s.preview_ui.office = Some(Box::new(OfficeEditor {
            slides: true,
            blocks: vec![shape(0, 0.1), shape(0, 0.5), shape(1, 0.1)],
            pages: vec![vec![0, 1], vec![2]],
            order: vec![0, 1],
            ..Default::default()
        }));
        let mut rt = rune::Runtime::new(s, render, (440., 600.), rune::Env::new(false, 1.));
        rt.frame(0.);
        let click = |rt: &mut rune::Runtime<AppState>, key: &str| {
            let [x, y, w, h] = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0;
            assert!(w > 0.0 && h > 0.0, "zero-sized {key}");
            rt.pointer_down(x + w / 2., y + h / 2.);
            rt.pointer_up(x + w / 2., y + h / 2.);
            rt.frame(0.016);
        };
        click(&mut rt, "office-slide-shape-1");
        assert_eq!(rt.state.preview_ui.office.as_ref().unwrap().selected, 1);
        click(&mut rt, "office-slide-move-down");
        let editor = rt.state.preview_ui.office.as_ref().unwrap();
        assert_eq!(editor.order, [1, 0]);
        assert_eq!(editor.page, 1);
        assert!(rt.presented("office-slide-shape-1").is_some());
        click(&mut rt, "office-slide-prev");
        assert_eq!(rt.state.preview_ui.office.as_ref().unwrap().page, 0);
        // The outgoing slide can remain in the presentation tree during its fade.
        click(&mut rt, "office-slide-shape-2");
        assert_eq!(rt.state.preview_ui.office.as_ref().unwrap().selected, 2);
        for _ in 0..30 {
            rt.frame(0.016);
        }
        assert!(rt.presented("office-slide-shape-1").is_none());
        rt.update(|s, _| s.active_file_preview.as_mut().unwrap().presentation = None);
        rt.frame(0.016);
        assert!(rt.presented("office-slide-draft").is_some());
        click(&mut rt, "office-slide-next");
        click(&mut rt, "office-slide-shape-1");
        assert_eq!(rt.state.preview_ui.office.as_ref().unwrap().selected, 1);
        assert!(rt.state.services.emitted_ws_commands.is_empty());
    }

    #[test]
    fn simplified_slide_uses_live_titles_and_skips_notes() {
        use cowork_protocol::office::OfficeBlock;
        let block = |label: &str, value: &str| OfficeBlock {
            text: value.into(),
            label: label.into(),
            ..Default::default()
        };
        let mut ed = OfficeEditor {
            blocks: vec![
                block("Notes", "Private"),
                block("Text", "Section"),
                block("Title", "Draft"),
            ],
            pages: vec![vec![0, 1, 2]],
            slides: true,
            ..Default::default()
        };
        assert_eq!(visible_blocks(&ed, 0).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(thumb_title(&ed, 0), "Draft");
        ed.field(2).text = "New title".into();
        assert_eq!(thumb_title(&ed, 0), "New title");
        assert_eq!(shape_text(&ed, &[1, 2]), "Section\nNew title");
        ed.field(2).text = "é".repeat(500);
        assert_eq!(shape_text(&ed, &[2]).chars().count(), MAX_SHAPE_CHARS);
    }

    #[test]
    fn shape_tracks_the_fitted_slide_across_resizes_and_accepts_a_click() {
        fn render(_: &usize, _: &mut rune::Cx<usize>) -> El {
            let rect = OfficeRect {
                x: 0.25,
                y: 0.125,
                width: 0.50,
                height: 0.25,
            };
            let hit = el().key("target").on_press(|n: &mut usize| *n += 1);
            el().w_full().h_full().center().child(
                el().key("slide")
                    .aspect_fit(2.0)
                    .child(hit_area(shape_bounds(rect).unwrap(), hit)),
            )
        }
        let mut rt = rune::Runtime::new(0, render, (480.0, 240.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        for size in [(320.0, 400.0), (800.0, 240.0)] {
            rt.set_viewport(size, 1.0);
            rt.frame(0.0);
            let [x, y, w, h] = rt.presented("slide").unwrap().0;
            let actual = rt.presented("target").unwrap().0;
            let expected = [x + w * 0.25, y + h * 0.125, w * 0.5, h * 0.25];
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| (*a - b).abs() <= 1.0),
                "target {actual:?} expected {expected:?}"
            );
            let (px, py) = (x + w * 0.5, y + h * 0.25);
            rt.pointer_down(px, py);
            rt.pointer_up(px, py);
            rt.frame(0.016);
        }
        assert_eq!(rt.state, 2);
    }

    #[test]
    fn shape_mapping_preserves_edges_and_clips_off_slide_objects() {
        let rect = OfficeRect {
            x: 0.25,
            y: 0.125,
            width: 0.5,
            height: 0.125,
        };
        let [right, bottom, w, h] = shape_bounds(rect).unwrap();
        assert_eq!(
            [right, bottom, right * w, bottom * h],
            [0.75, 0.25, 0.5, 0.125]
        );
        let clipped = OfficeRect {
            x: -0.125,
            width: 1.5,
            ..rect
        };
        assert_eq!(shape_bounds(clipped).unwrap(), [1.0, 0.25, 1.0, 0.5]);
        assert!(shape_bounds(OfficeRect { x: 1.25, ..rect }).is_none());
        assert!(
            shape_bounds(OfficeRect {
                y: f64::NAN,
                ..rect
            })
            .is_none()
        );
    }
}
