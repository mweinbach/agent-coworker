//! What the tests that write `tests/fixtures/interop` share. Each file there holds inputs and what Rust makes
//! of them, and Blood's tests go through the same file. Set `COWORK_WRITE_INTEROP_FIXTURE=1` to write them
//! again.

use std::path::Path;

use cowork_inference::{CanonicalMessage, ProviderTransportError, StreamEvent, TurnUsage};
use serde_json::{Map, Value, json};

pub(crate) const TIME: &str = "2026-12-01T00:00:00Z";

/// Fails if `<name>.json` no longer says what Rust does.
pub(crate) fn check_fixture(name: &str, lists: &[(&str, Value)]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(format!("{name}.json"));
    // One case per line, so a change shows which ones it is about.
    let lists: Vec<String> = lists
        .iter()
        .map(|(name, cases)| {
            let lines: Vec<String> = cases
                .as_array()
                .unwrap()
                .iter()
                .map(Value::to_string)
                .collect();
            format!("\"{name}\": [\n{}\n]", lines.join(",\n"))
        })
        .collect();
    let text = format!("{{\n{}\n}}\n", lists.join(",\n"));
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    // Reading a number back can change its last digit, so both sides are read back.
    let cases: Value = serde_json::from_str(&text).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        saved == cases,
        "Rust no longer does what {} says. If that is right, write it again and run the Blood tests.",
        path.display()
    );
}

/// The same numbers on every run, for cases nobody would think of.
pub(crate) struct Dice(pub(crate) u64);

impl Dice {
    pub(crate) fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) as usize) % sides
    }

    pub(crate) fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.roll(from.len())]
    }
}

pub(crate) fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// Leaves out what the Blood events don't have, and whatever is empty. What a tool gave stays as it is.
pub(crate) fn event_json(event: &StreamEvent) -> Value {
    let mut fields = object(&serde_json::to_value(event).unwrap());
    fields.remove("turn_id");
    fields.retain(|key, v| {
        key == "arguments"
            || key == "result"
            || !(v.is_null() || *v == json!(false) || *v == json!([]))
    });
    Value::Object(fields)
}

/// How a stream ended. Errors that begin with `unreadable` keep only that, because the parsers' own words
/// differ.
pub(crate) fn end_json(
    read: Result<(CanonicalMessage, TurnUsage), ProviderTransportError>,
    unreadable: &str,
) -> Value {
    match read {
        Ok((assistant, usage)) => {
            let mut message = serde_json::to_value(&assistant).unwrap();
            message["createdAt"] = json!(TIME);
            json!({"message": message, "usage": usage})
        }
        Err(e) => {
            let message = if e.message.starts_with(unreadable) {
                unreadable
            } else {
                &e.message
            };
            json!({"error": message, "code": e.code, "retry": e.is_retryable()})
        }
    }
}
