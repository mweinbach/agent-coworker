//! Presentations with hundreds of slides.

use std::time::Instant;

use super::*;

#[test]
fn a_long_presentation_draws_only_what_is_in_view() {
    let slides: Vec<Value> = (0..500)
        .map(
            |i| json!({"layout": "content", "title": format!("Slide {i}"), "body": ["One", "Two"]}),
        )
        .collect();
    let spec = json!({"title": "Long", "slides": slides});
    let (made, _) =
        cowork_office::slides::create(spec.as_object().unwrap(), &Files::default()).unwrap();
    let start = Instant::now();
    let mut rt = open(&made.save().unwrap());
    eprintln!("opened in {:.1} ms", start.elapsed().as_secs_f64() * 1000.);
    assert_eq!(deck(&rt).count(), 500);
    assert!(deck(&rt).thumbs.len() < 40, "{}", deck(&rt).thumbs.len());

    let mut times = Vec::new();
    for x in 0..30 {
        let start = Instant::now();
        with(&mut rt.state, |e| {
            let shape = e.shapes()[0].id.clone();
            let op = json!({"op": "set_position", "slide": e.slide, "shape": shape, "x": 10 + x});
            e.edit(Reach::Slide, vec![op]);
        });
        rt.frame(0.016);
        times.push(start.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    eprintln!(
        "30 changes: median {:.1} ms, p95 {:.1} ms",
        times[15], times[28]
    );

    // Scrolling the list draws the slides that come into view, and lets go of those far away.
    let [x, y, w, h] = rt.presented("slides-list").unwrap().0;
    for _ in 0..200 {
        rt.wheel(x + w / 2., y + h / 2., -400.);
        rt.frame(0.016);
    }
    let last = &deck(&rt).id_at(499).unwrap();
    assert!(deck(&rt).rows.end >= 499, "{:?}", deck(&rt).rows);
    assert!(deck(&rt).thumbs.contains_key(last));
    assert!(deck(&rt).thumbs.len() < 100, "{}", deck(&rt).thumbs.len());
}
