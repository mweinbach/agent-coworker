//! The viewer retains the exact image that was decoded and checked for this window.
//! Opening a preview never interprets a caption as a path or reopens the source.

use rune::{Color, Cursor, Cx, El, Image, Tx, el};
use rune_kit::{ImageZoom, Kit, Preview, image_zoom};

use crate::state::AppState;
use crate::theme::ThemeTokens;

struct Picture {
    image: Image,
    label: String,
    thread: String,
    backing: Option<Color>,
}

#[derive(Default)]
pub(crate) struct ImageViewer {
    picture: Option<Picture>,
    pub(super) chart: Option<super::interactive_chart::Expanded>,
    pub(super) html: Option<super::html_render::Expanded>,
    zoom: ImageZoom,
}

impl ImageViewer {
    pub(crate) fn is_open(&self) -> bool {
        self.picture.is_some() || self.chart.is_some() || self.html.is_some()
    }

    pub(super) fn is_html_expanded(&self, key: &str) -> bool {
        self.html.as_ref().is_some_and(|h| h.key == key)
    }

    pub(super) fn expanded_html_key(&self) -> Option<&str> {
        self.html.as_ref().map(|h| h.key.as_str())
    }

    pub(crate) fn open_image(&mut self, thread: String, image: Image, label: String) {
        self.chart = None;
        self.html = None;
        self.picture = Some(Picture {
            image,
            label,
            thread,
            backing: None,
        });
        self.zoom.reset();
    }

    pub(crate) fn open_html(
        &mut self,
        thread: String,
        key: String,
        attachment_id: String,
        title: String,
        workspace_id: Option<String>,
    ) {
        self.chart = None;
        self.picture = None;
        self.html = Some(super::html_render::Expanded::new(
            thread,
            key,
            attachment_id,
            title,
            workspace_id,
        ));
    }

    pub(crate) fn close(&mut self) {
        self.chart = None;
        self.html = None;
        if self.picture.take().is_some() {
            self.zoom.reset();
        }
    }

    pub(crate) fn poll(&mut self, thread: Option<&str>, now: f64, tx: &mut Tx) -> bool {
        if let Some(html) = &self.html {
            if Some(html.thread.as_str()) != thread {
                self.close();
                return true;
            }
            return false;
        }
        if let Some(chart) = &self.chart {
            if Some(chart.thread.as_str()) != thread {
                self.close();
                return true;
            }
            return false;
        }
        let Some(picture) = &self.picture else {
            return false;
        };
        if Some(picture.thread.as_str()) != thread {
            self.close();
            return true;
        }
        self.zoom.poll(now, tx)
    }

    pub(super) fn overlay(
        &self,
        s: &AppState,
        cx: &Cx<AppState>,
        k: &Kit,
        t: &ThemeTokens,
    ) -> Option<El> {
        if let Some(html) = &self.html {
            return Some(html.overlay(s, k, t, cx.window_size(), cx.chrome_insets()));
        }
        if let Some(chart) = &self.chart {
            return Some(chart.overlay(&s.chat_ui.charts, k, t, cx.window_size()));
        }
        let picture = self.picture.as_ref()?;
        let [width, height] = picture.image.size()?;
        let (w, h) = cx.window_size();
        let mut image = el()
            .key("chat-preview-image")
            .role("image")
            .label(picture.label.clone())
            .pixels(picture.image.pixels());
        if let Some(color) = picture.backing {
            image = image.fill(color);
        }
        Some(
            Preview::new(
                |s: &mut AppState| &mut s.chat_ui.image_viewer.zoom,
                [width as f32, height as f32],
                image,
            )
            .on_close(|s, _| s.chat_ui.image_viewer.close())
            .labels("Zoom out", "Fit to window", "Zoom in", "Close preview")
            .bar_fill(t.popover_bg)
            .build(&self.zoom, k, [w, h], s.effective_reduce_motion())
            .role("dialog")
            .label("Image preview")
            .fill(t.app_bg)
            // A crossfade superimposes two sets of axis labels at different scales.
            .transition(rune::Transition::none())
            .instant_changes(),
        )
    }
}

/// A zoom cursor and a focusable control keep labels at the edges of charts unobstructed.
pub(super) fn expandable(surface: El, image: &Image, label: &str) -> El {
    expandable_with_backing(surface, image, label, None)
}

/// Keep transparent chart regions on the same paper color at every zoom level.
pub(super) fn expandable_with_backing(
    mut surface: El,
    image: &Image,
    label: &str,
    backing: Option<Color>,
) -> El {
    if let Some(color) = backing {
        surface = surface.fill(color);
    }
    let image = image.clone();
    let label = label.to_owned();
    surface
        .role("button")
        .label(format!("Enlarge {label}"))
        .focusable(true)
        .help("Open image preview")
        .cursor(Cursor::ZoomIn)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let Some(thread) = s.route().active_thread_id.clone() else {
                return;
            };
            let viewer = &mut s.chat_ui.image_viewer;
            viewer.picture = Some(Picture {
                image: image.clone(),
                label: label.clone(),
                thread,
                backing,
            });
            tx.focus(image_zoom::KEY, false);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{Action, NavAction};
    use rune::{Env, Key, KeyEvent, Runtime};

    fn mount(scene: impl FnOnce(&mut AppState), reduced: bool) -> Runtime<AppState> {
        let mut s = AppState::default();
        scene(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = reduced;
        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 970.0), Env::new(false, 1.5));
        rt.on_key = Some(crate::handle_key);
        rt.poll = Some(crate::poll_app);
        rt.frame(0.0);
        rt
    }

    fn settle(rt: &mut Runtime<AppState>) {
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn click(rt: &mut Runtime<AppState>, (x, y): (f32, f32)) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn figure(rt: &Runtime<AppState>) -> (f32, f32) {
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.label.as_deref() == Some("Enlarge visualization"))
            .expect("clickable visualization")
            .rect;
        (x + w / 2.0, y + h / 2.0)
    }

    #[test]
    fn preview_zoom_pan_and_escape_do_not_navigate_or_zoom_the_app() {
        for reduced in [true, false] {
            let mut rt = mount(crate::scene_comparison, reduced);
            let origin = figure(&rt);
            let app_scale = rt.state.ui_scale;
            click(&mut rt, origin);
            assert!(rt.find(image_zoom::KEY).is_some());
            let fit = rt.presented("chat-preview-image").unwrap().0;
            let zoom_in = rt.find("image-preview-zoom-in").unwrap();
            click(&mut rt, zoom_in);
            let zoomed = rt.presented("chat-preview-image").unwrap().0;
            assert!(zoomed[2] > fit[2] * 1.25, "{zoomed:?} {fit:?}");
            assert_eq!(rt.state.ui_scale, app_scale);
            assert!(!rt.state.chat_ui.image_viewer.zoom.gliding());
            let (x, y) = rt.find("image-preview-body").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + 20.0, y);
            rt.pointer_move(x + 65.0, y);
            rt.pointer_up(x + 65.0, y);
            settle(&mut rt);
            assert!(rt.state.chat_ui.image_viewer.zoom.view().x > 0.0);
            rt.key(KeyEvent::from(Key::Escape));
            settle(&mut rt);
            assert!(rt.state.chat_ui.image_viewer.is_open());
            assert_eq!(rt.presented("chat-preview-image").unwrap().0, fit);
            rt.key(KeyEvent::from(Key::Escape));
            settle(&mut rt);
            assert!(!rt.state.chat_ui.image_viewer.is_open());
            assert!(rt.state.chat_ui.comparison.is_some());
            assert_eq!(figure(&rt), origin);
        }
    }

    #[test]
    fn the_selected_gallery_image_opens_and_closes_in_place() {
        let mut rt = mount(
            |state| {
                crate::scene_insights(state);
                state.thread_runtime_by_id.get_mut("release-check").unwrap().replace_feed(vec![
                    crate::demo_text(
                        "gallery",
                        crate::state::FeedMessageRole::Assistant,
                        r#"```ui
{"type":"gallery","images":[{"src":"Cool.svg","caption":"Lagoon"},{"src":"Warm.svg","caption":"Marigold"}]}
```"#,
                        1,
                    ),
                ]);
            },
            true,
        );
        settle(&mut rt);
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Enlarge Marigold"))
            .unwrap()
            .rect;
        click(&mut rt, (x + w / 2.0, y + h / 2.0));
        let picture = rt.state.chat_ui.image_viewer.picture.as_ref().unwrap();
        assert_eq!(picture.label, "Marigold");
        assert!(picture.backing.is_none());
        assert_eq!(picture.thread, "release-check");
        let close = rt.find("image-preview-close").unwrap();
        click(&mut rt, close);
        assert!(!rt.state.chat_ui.image_viewer.is_open());
        assert!(rt.state.services.emitted_native_commands.is_empty());
    }

    #[test]
    fn zoomed_transparent_chart_retains_its_white_backing() {
        use sha2::{Digest, Sha256};

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("chart.png");
        rune::render::write_png(&source, 80, 40, &[0; 80 * 40 * 4]).unwrap();
        let id = hex::encode(Sha256::digest(std::fs::read(&source).unwrap()));
        let file = dir
            .path()
            .join(cowork_protocol::visualization_path(&id).unwrap());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::rename(source, file).unwrap();
        let mut rt = mount(
            |state| {
                crate::scene_insights(state);
                state.workspaces[0].path = dir.path().to_string_lossy().into_owned();
                state
                    .thread_runtime_by_id
                    .get_mut("release-check")
                    .unwrap()
                    .replace_feed(vec![crate::demo_text(
                        "transparent",
                        crate::state::FeedMessageRole::Assistant,
                        &format!("[## visualization {id}]"),
                        1,
                    )]);
            },
            true,
        );
        let origin = figure(&rt);
        click(&mut rt, origin);
        let picture = rt.state.chat_ui.image_viewer.picture.as_ref().unwrap();
        assert_eq!(picture.backing, Some(Color::WHITE));
    }

    #[test]
    fn chart_preview_keeps_its_proportions_across_resize_and_drops_on_navigation() {
        let mut rt = mount(crate::scene_insights, true);
        let origin = figure(&rt);
        click(&mut rt, origin);
        let picture = rt.state.chat_ui.image_viewer.picture.as_ref().unwrap();
        assert!(picture.backing.is_none(), "the report PNG is fully opaque");
        rt.set_viewport((360.0, 420.0), 1.5);
        settle(&mut rt);
        let [x, y, w, h] = rt.presented("chat-preview-image").unwrap().0;
        assert!(x >= 0.0 && y >= 40.0 && x + w <= 360.0 && y + h <= 380.0);
        assert!((w - h * 1536.0 / 528.0).abs() < 1.0, "{w} x {h}");
        rt.state.dispatch(Action::Navigate(NavAction::OpenNewChat {
            workspace_id: None,
        }));
        assert!(!rt.state.chat_ui.image_viewer.is_open());
    }
}
