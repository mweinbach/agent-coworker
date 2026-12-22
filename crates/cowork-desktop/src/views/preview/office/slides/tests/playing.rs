//! Video and sound, in the editor and in a show. Headless runs play without any sound.

use super::super::media::tests::sound;
use super::super::media::{Finding, Preview, Problem};
use super::*;

/// Three slides, with sounds on the first two.
fn open_sounds(first: Value, second: Option<Value>) -> Runtime<AppState> {
    let mut deck = Deck::open(&sample()).unwrap();
    let files = Files::from([("a.wav".to_owned(), sound(2.0))]);
    let add = |slide: usize, settings: &Value| {
        let mut op =
            json!({ "op": "add_media", "slide": slide, "path": "a.wav", "x": 400, "y": 300 });
        let own = op.as_object_mut().unwrap();
        own.extend(settings.as_object().unwrap().clone());
        op
    };
    let mut operations = vec![add(1, &first)];
    operations.extend(second.map(|settings| add(2, &settings)));
    deck.edit(&operations, &files).unwrap();
    open(&deck.save().unwrap())
}

#[test]
fn a_file_that_cannot_be_opened_says_why() {
    let mut rt = open_sounds(json!({}), None);
    let of = Finding {
        slide: deck(&rt).slide.clone(),
        media: deck(&rt).motion.as_ref().unwrap().motion.media[0].clone(),
    };
    let address = "https://example.com/talk.mp4".to_owned();
    rt.update(|s, _| {
        with(s, |e| {
            let source = Err(Problem::Online(address.clone()));
            e.preview = Some(Preview::new(of, source, None));
        });
    });
    rt.frame(0.016);
    assert!(rt.presented("slides-media-time").is_none());
    click(&mut rt, "slides-media-link");
    // The app asks before it leaves for the browser.
    assert_eq!(
        rt.state.pending_external_url.as_deref(),
        Some(address.as_str())
    );
}

// Linux plays with the GStreamer of the system, which a test cannot count on.
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod with_a_player {
    use super::super::super::media::Clip;
    use super::*;

    fn wait(rt: &mut Runtime<AppState>, seconds: f64) {
        let mut left = seconds;
        while left > 1e-6 {
            let step = left.min(0.02);
            rt.frame(step);
            rt.update_if(poll);
            left -= step;
        }
        rt.frame(0.0);
    }

    /// The number of the first sound on the open slide.
    fn sound_shape(rt: &Runtime<AppState>) -> String {
        let motion = deck(rt).motion.as_ref().unwrap();
        motion.motion.media[0].shape.clone()
    }

    fn clip(rt: &Runtime<AppState>) -> Option<&Clip> {
        deck(rt).preview.as_ref().map(Preview::clip)
    }

    fn select(rt: &mut Runtime<AppState>, shape: &str) {
        rt.update(|s, _| {
            with(s, |e| e.selected = vec![shape.to_owned()]);
        });
        rt.frame(0.016);
    }

    fn scroll_to(rt: &mut Runtime<AppState>, control: &str) {
        rt.update(|_, tx| tx.scroll_into_view_in("slides-motion-body", control));
        rt.frame(1.0);
    }

    fn show(rt: &mut Runtime<AppState>) {
        click(rt, "slides-present");
        assert!(deck(rt).is_showing());
        wait(rt, 0.02);
    }

    fn is_playing(rt: &Runtime<AppState>, slide: usize, shape: &str) -> bool {
        let id = deck(rt).id_at(slide).unwrap();
        deck(rt).playing(&id, shape)
    }

    fn press_key(rt: &mut Runtime<AppState>, own: Key) {
        key(rt, own, Mods::default());
        wait(rt, 0.02);
    }

    /// Three slides, whose transitions start and stop sounds.
    fn open_transitions(loops: bool) -> Runtime<AppState> {
        let slides =
            json!({ "slides": [{ "title": "One" }, { "title": "Two" }, { "title": "Three" }] });
        let slides = slides.as_object().unwrap();
        let (mut deck, _) = cowork_office::slides::create(slides, &Files::new()).unwrap();
        let files = Files::from([("song.wav".to_owned(), sound(1.0))]);
        let operations = [
            json!({ "op": "set_transition", "slide": 1, "type": "fade", "duration": 0.2, "sound": "song.wav", "loop_sound": loops }),
            json!({ "op": "set_transition", "slide": 3, "sound": "stop_previous" }),
        ];
        deck.edit(&operations, &files).unwrap();
        open(&deck.save().unwrap())
    }

    #[test]
    fn the_sound_of_a_transition_goes_on_until_another_slide_ends_it() {
        let mut rt = open_transitions(true);
        show(&mut rt);
        assert!(deck(&rt).sounds());
        // It loops, also on the next slide.
        wait(&mut rt, 1.4);
        assert!(deck(&rt).sounds());
        press_key(&mut rt, Key::Right);
        wait(&mut rt, 0.1);
        assert_eq!(deck(&rt).index(), 1);
        assert!(deck(&rt).sounds());
        press_key(&mut rt, Key::Right);
        wait(&mut rt, 0.1);
        assert_eq!(deck(&rt).index(), 2);
        assert!(!deck(&rt).sounds());

        // Without the loop it ends by itself, and going back plays nothing.
        let mut rt = open_transitions(false);
        show(&mut rt);
        wait(&mut rt, 1.4);
        assert!(!deck(&rt).sounds());
        press_key(&mut rt, Key::Right);
        press_key(&mut rt, Key::Left);
        wait(&mut rt, 0.1);
        assert_eq!(deck(&rt).index(), 0);
        assert!(!deck(&rt).sounds());
    }

    #[test]
    fn a_bookmark_in_a_sound_starts_an_animation() {
        let mut rt = open_sounds(json!({ "start": "automatic", "trim_start": 0.25 }), None);
        let media = sound_shape(&rt);
        let title = deck(&rt).shapes()[0].id.clone();
        rt.update(|s, _| {
            let operations = vec![
                json!({ "op": "set_media", "slide": 1, "shape": media, "bookmarks": [{ "name": "Now", "time": 0.75 }] }),
                json!({ "op": "add_animation", "slide": 1, "shape": title, "effect": "appear", "trigger": media, "bookmark": "Now" }),
            ];
            with(s, |e| e.edit(Reach::Slide, operations))
                .unwrap()
                .unwrap();
        });
        show(&mut rt);
        assert_eq!(
            deck(&rt).moving().as_deref(),
            Some(&*format!("slides-show-{title}"))
        );
        let own = format!("slides-show-{title}");
        wait(&mut rt, 0.2);
        assert!(rt.presented(&own).is_none());
        wait(&mut rt, 0.6);
        assert!(rt.presented(&own).is_some());
    }

    #[test]
    fn captions_are_shown_and_can_be_turned_off() {
        let mut rt = open_sounds(json!({ "start": "automatic" }), None);
        let op = json!({ "op": "set_media", "slide": 1, "shape": sound_shape(&rt) });
        let words = b"WEBVTT\n\n00:00.300 --> 00:01.200\nHello\n".to_vec();
        rt.update(|s, _| {
            let path = std::path::Path::new("talk.en.vtt");
            with(s, |e| e.place_captions(path, op, Ok(words)));
        });
        show(&mut rt);
        wait(&mut rt, 0.1);
        assert!(rt.presented("slides-show-caption").is_none());
        wait(&mut rt, 0.4);
        assert!(rt.presented("slides-show-caption").is_some());
        let letter = |rt: &mut Runtime<AppState>| press_key(rt, Key::Text("c".into()));
        letter(&mut rt);
        assert!(rt.presented("slides-show-caption").is_none());
        assert!(rt.presented("slides-show-notice").is_some());
        letter(&mut rt);
        assert!(rt.presented("slides-show-caption").is_some());
        wait(&mut rt, 1.0);
        assert!(rt.presented("slides-show-caption").is_none());
        // What was switched is said for a moment only.
        wait(&mut rt, 1.5);
        assert!(rt.presented("slides-show-notice").is_none());
    }

    #[test]
    fn bookmarks_are_set_where_the_sound_is_and_start_animations() {
        let mut rt = open_sounds(json!({}), None);
        let media = sound_shape(&rt);
        let title = deck(&rt).shapes()[0].id.clone();
        click(&mut rt, "slides-motion-toggle");
        select(&mut rt, &media);
        assert!(rt.presented("slides-motion-mark").is_none());
        let button = format!("slides-media-{media}");
        click(&mut rt, &button);
        wait(&mut rt, 0.5);
        click(&mut rt, &button);
        let at = clip(&rt).unwrap().progress().0;
        for _ in 0..2 {
            scroll_to(&mut rt, "slides-motion-mark");
            click(&mut rt, "slides-motion-mark");
        }
        // The sound stays open where it was.
        assert!(clip(&rt).is_some());
        let own = deck(&rt).motion.as_ref().unwrap().motion.media[0].clone();
        assert_eq!(own.bookmarks.len(), 2);
        assert!(
            (f64::from(own.bookmarks[0].at) - at).abs() < 1e-3,
            "{own:?}"
        );
        scroll_to(&mut rt, "slides-motion-unmark-Bookmark 2");
        click(&mut rt, "slides-motion-unmark-Bookmark 2");
        let own = deck(&rt).motion.as_ref().unwrap().motion.media[0].clone();
        assert_eq!(own.bookmarks.len(), 1);

        select(&mut rt, &title);
        rt.update(|s, _| {
            with(s, |e| e.add_animation("fade", "entrance", false));
        });
        rt.frame(0.016);
        scroll_to(&mut rt, "slides-motion-Start");
        click(&mut rt, "slides-motion-Start");
        let mark = format!("slides-motion-mark-{media}-Bookmark 1");
        rt.update(|_, tx| tx.scroll_into_view(mark.clone()));
        rt.frame(1.0);
        click(&mut rt, &mark);
        let timeline = &deck(&rt).motion.as_ref().unwrap().motion.timeline;
        let causes = timeline
            .triggers
            .iter()
            .map(|t| t.cause.bookmark.as_deref());
        assert_eq!(causes.flatten().collect::<Vec<_>>(), ["Bookmark 1"]);
    }

    #[test]
    fn the_editor_plays_pauses_and_moves_to_another_time() {
        let mut rt = open_sounds(json!({ "trim_start": 0.5 }), None);
        let button = format!("slides-media-{}", sound_shape(&rt));
        click(&mut rt, &button);
        wait(&mut rt, 0.6);
        let (at, length) = clip(&rt).unwrap().progress();
        assert!(clip(&rt).unwrap().is_playing());
        assert!((length.unwrap() - 1.5).abs() < 0.05, "{length:?}");
        assert!(at > 0.3 && at < 1.5, "{at}");
        click(&mut rt, &button);
        assert!(!clip(&rt).unwrap().is_playing());
        let paused = clip(&rt).unwrap().progress().0;
        wait(&mut rt, 0.3);
        assert_eq!(clip(&rt).unwrap().progress().0, paused);

        // A click near the end of the time bar goes there, and then it plays to its end.
        let [x, y, w, h] = rt.presented("slides-media-time").unwrap().0;
        press(
            &mut rt,
            [x + w * 0.9, y + h / 2.0],
            [x + w * 0.9, y + h / 2.0],
        );
        let moved = clip(&rt).unwrap().progress().0;
        assert!(moved > 1.0, "{moved}");
        click(&mut rt, &button);
        wait(&mut rt, 1.0);
        assert!(!clip(&rt).unwrap().is_on());

        click(&mut rt, "slides-media-stop");
        assert!(clip(&rt).is_none());
    }

    #[test]
    fn a_play_button_in_the_preview_opens_the_editor_and_plays() {
        let mut rt = open_sounds(json!({}), None);
        let shape = sound_shape(&rt);
        let bytes = deck(&rt).now.deck.save().unwrap();
        rt.update(|s, _| {
            s.preview_ui.office = None;
            let slide = json!({
                "slideIndex": 0, "pngBase64": "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%2216%22%20height%3D%229%22%2F%3E",
                "media": [{ "shapeId": shape, "name": "Song", "isVideo": false, "left": 400, "top": 500, "width": 40, "height": 80 }]
            });
            let preview = s.active_file_preview.as_mut().unwrap();
            preview.presentation = Some(Box::new(
                crate::views::preview::state::PresentationPreviewData::from_rpc_payload(
                    &json!({ "ok": true, "slides": [slide] }),
                ),
            ));
        });
        rt.frame(0.016);
        click(&mut rt, &format!("pptx-play-{shape}"));
        rt.update(|s, _| crate::views::preview::office::answer_open(s, &bytes));
        wait(&mut rt, 0.1);
        assert!(clip(&rt).unwrap().is_playing());
    }

    #[test]
    fn leaving_the_slide_or_changing_the_sound_ends_it() {
        let mut rt = open_sounds(json!({}), None);
        let shape = sound_shape(&rt);
        let button = format!("slides-media-{shape}");
        click(&mut rt, &button);
        assert!(clip(&rt).is_some());
        // Other edits leave it alone.
        let edit = |rt: &mut Runtime<AppState>, op: Value| {
            rt.update(|s, _| {
                with(s, |e| e.edit(Reach::Slide, vec![op]))
                    .unwrap()
                    .unwrap();
            });
        };
        edit(
            &mut rt,
            json!({ "op": "add_text_box", "slide": 1, "text": "Hi", "x": 10, "y": 10, "width": 90, "height": 30 }),
        );
        assert!(clip(&rt).is_some());
        edit(
            &mut rt,
            json!({ "op": "set_media", "slide": 1, "shape": shape, "volume": 10 }),
        );
        assert!(clip(&rt).is_none());
        click(&mut rt, &button);
        assert!(clip(&rt).is_some());
        rt.update(|s, _| {
            with(s, |e| e.go_to(1));
        });
        assert!(clip(&rt).is_none());
    }

    #[test]
    fn a_click_on_a_sound_in_a_show_plays_and_pauses_it() {
        let mut rt = open_sounds(json!({}), None);
        let shape = sound_shape(&rt);
        show(&mut rt);
        assert!(!is_playing(&rt, 0, &shape));
        let own = format!("slides-show-{shape}");
        click(&mut rt, &own);
        assert!(is_playing(&rt, 0, &shape));
        assert_eq!(deck(&rt).index(), 0);
        click(&mut rt, &own);
        assert!(!is_playing(&rt, 0, &shape));
        click(&mut rt, &own);
        press_key(&mut rt, Key::Right);
        assert_eq!(deck(&rt).index(), 1);
        assert!(!is_playing(&rt, 0, &shape));
    }

    #[test]
    fn a_sound_can_start_by_itself_and_go_on_across_slides() {
        let settings = json!({ "start": "automatic", "across_slides": true, "loop": true });
        let mut rt = open_sounds(
            settings,
            Some(json!({ "start": "automatic", "hide_when_stopped": true })),
        );
        let shape = sound_shape(&rt);
        show(&mut rt);
        assert!(is_playing(&rt, 0, &shape));
        press_key(&mut rt, Key::Right);
        assert_eq!(deck(&rt).index(), 1);
        assert!(is_playing(&rt, 0, &shape));
        let second = sound_shape(&rt);
        let icon = format!("slides-show-{second}");
        assert!(is_playing(&rt, 1, &second));
        assert!(rt.presented(&icon).is_some());
        // It loops, and the other one ends and goes away.
        wait(&mut rt, 2.6);
        assert!(is_playing(&rt, 0, &shape));
        assert!(!is_playing(&rt, 1, &second));
        assert!(rt.presented(&icon).is_none());
        // The end of the show ends everything.
        press_key(&mut rt, Key::Escape);
        assert!(!is_playing(&rt, 0, &shape));
    }

    #[test]
    fn a_sound_in_the_sequence_waits_for_its_click_and_stops_on_the_way_back() {
        let mut rt = open_sounds(json!({ "start": "in_sequence" }), None);
        let shape = sound_shape(&rt);
        show(&mut rt);
        assert!(!is_playing(&rt, 0, &shape));
        press_key(&mut rt, Key::Right);
        assert_eq!(deck(&rt).index(), 0);
        assert!(is_playing(&rt, 0, &shape));
        press_key(&mut rt, Key::Left);
        assert_eq!(deck(&rt).index(), 0);
        assert!(!is_playing(&rt, 0, &shape));
    }
}
