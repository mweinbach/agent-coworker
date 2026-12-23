//! Fixtures for `blood/drawing`.

use super::expect_json;
use crate::render::Color;

#[test]
fn colors() {
    let made: Vec<_> = [
        "#1a2B3c", "801A2B3C", " ffffff ", "", "#", "12345", "1234567", "12345g", "ü1234",
    ]
    .map(|raw| {
        let read = Color::from_hex(raw).map(|c| [c.r, c.g, c.b, c.a]);
        let half = read.map(|c| Color::rgb(c[0], c[1], c[2]).with_alpha(0.5).a);
        serde_json::json!({ "raw": raw, "read": read, "halfAlpha": half })
    })
    .into();
    expect_json("drawing", "colors.json", &made);
}
