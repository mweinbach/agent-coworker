//! The text next to a form that has its caption, its size, and how it opens.

use super::block::MAX_POINTS;
use super::model::{Form, StartUpPosition};

/// Takes over what the text says. What it does not say stays.
pub(super) fn read(text: &str, form: &mut Form) {
    let mut lines = text
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.starts_with("Begin"));
    // `Begin {C62A69F0-16DC-11CE-9E98-00AA00574A4F} UserForm1`
    if let Some(name) = lines.next().and_then(|l| l.split_whitespace().nth(2)) {
        form.name = name.to_owned();
    }
    for line in lines.take_while(|line| *line != "End") {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim_start();
        let words = || value.split('\'').next().unwrap_or_default().trim();
        let is_true = || !matches!(words().to_ascii_lowercase().as_str(), "0" | "false");
        // Twentieths of a point.
        let length = |old: f32| {
            let number = words().parse::<f32>().ok().filter(|n| n.is_finite());
            number.map_or(old, |n| (n / 20.0).clamp(-MAX_POINTS, MAX_POINTS))
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "caption" => form.caption = quoted(value),
            "tag" => form.tag = quoted(value),
            "clientwidth" => form.width = length(form.width).max(0.0),
            "clientheight" => form.height = length(form.height).max(0.0),
            "clientleft" => form.left = length(form.left),
            "clienttop" => form.top = length(form.top),
            "showmodal" => form.is_modal = is_true(),
            "enabled" => form.is_enabled &= is_true(),
            "righttoleft" => form.is_right_to_left = is_true(),
            "startupposition" => {
                let number = words().parse().ok();
                form.start_up_position = number
                    .and_then(StartUpPosition::from_number)
                    .unwrap_or(form.start_up_position);
            }
            _ => {}
        }
    }
}

/// The text between quotes, where a quote inside is written twice.
fn quoted(value: &str) -> String {
    let mut text = String::new();
    let mut letters = value.strip_prefix('"').unwrap_or(value).chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '"' && letters.next_if_eq(&'"').is_none() {
            break;
        }
        text.push(letter);
    }
    text
}

/// The text for a form, with the values that are not as usual.
pub(super) fn write(form: &Form) -> String {
    let twips = |points: f32| (points * 20.0).round() as i64;
    let quote = |text: &str| format!("\"{}\"", text.replace('"', "\"\""));
    let mut lines = vec![
        ("Caption", quote(&form.caption)),
        ("ClientHeight", twips(form.height).to_string()),
        ("ClientLeft", twips(form.left).to_string()),
        ("ClientTop", twips(form.top).to_string()),
        ("ClientWidth", twips(form.width).to_string()),
    ];
    if !form.is_enabled {
        lines.push(("Enabled", "0   'False".into()));
    }
    if form.is_right_to_left {
        lines.push(("RightToLeft", "-1  'True".into()));
    }
    if !form.is_modal {
        lines.push(("ShowModal", "0   'False".into()));
    }
    lines.push((
        "StartUpPosition",
        form.start_up_position.number().to_string(),
    ));
    if !form.tag.is_empty() {
        lines.push(("Tag", quote(&form.tag)));
    }
    let lines: String = lines
        .into_iter()
        .map(|(key, value)| format!("   {key:<16}=   {value}\r\n"))
        .collect();
    format!(
        "VERSION 5.00\r\nBegin {{C62A69F0-16DC-11CE-9E98-00AA00574A4F}} {} \r\n{lines}End\r\n",
        form.name
    )
}
