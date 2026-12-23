//! The Blood port (`blood/agent_releases`) must do the same as this file and `claude_sdk/installer.rs` with the
//! same input.
//!
//! `tests/fixtures/interop/managed_runtime.json` holds inputs and what Rust makes of them, and
//! `blood/agent_releases/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/agent_releases/src/lib.blood` lists it.

use serde_json::{Value, json};

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture};
use crate::claude_sdk::installer::{
    CLAUDE_SDK_MANAGED_VERSION, claude_platform_key, claude_sdk_override,
    claude_sdk_uses_oauth_token, pinned_claude_checksum,
};
use crate::credential_proxy::merge_loopback_no_proxy;

#[test]
fn blood_managed_runtime_cases_are_up_to_date() {
    check_fixture(
        "managed_runtime",
        &[
            ("targets", targets()),
            ("args", args()),
            ("order", order()),
            ("no_proxy", no_proxy()),
            ("overrides", overrides()),
            ("logins", logins()),
        ],
    );
}

fn targets() -> Value {
    let mut out = Vec::new();
    for platform in ["darwin", "linux", "win32", "freebsd", "Darwin", ""] {
        for arch in ["x64", "arm64", "ia32", "x86_64", ""] {
            for musl in [false, true] {
                let input = json!({"platform": platform, "arch": arch, "musl": musl});
                out.push(match ManagedRuntimeTarget::new(platform, arch, musl) {
                    Err(e) => json!({"input": input, "error": e}),
                    Ok(t) => {
                        let key = claude_platform_key(&t).unwrap();
                        json!({
                            "input": input,
                            "dir": t.dir_name(),
                            "program": format!("claude{}", t.exe_suffix()),
                            "claude": key,
                            "checksum": pinned_claude_checksum(CLAUDE_SDK_MANAGED_VERSION, key),
                            "version": CLAUDE_SDK_MANAGED_VERSION,
                        })
                    }
                });
            }
        }
    }
    json!(out)
}

/// `count` texts made of up to `most` of `parts`.
fn texts(seed: u64, count: usize, most: usize, parts: &[&str]) -> Vec<String> {
    let mut dice = Dice(seed);
    (0..count)
        .map(|_| {
            (0..dice.roll(most + 1))
                .map(|_| *dice.pick(parts))
                .collect()
        })
        .collect()
}

fn args() -> Value {
    let mut inputs: Vec<String> = [
        "",
        "   ",
        "acp --verbose",
        "[\"a b\", \"\", \"c\"]",
        " [\"a\"] ",
        "[]",
        "[1, 2]",
        "[\"a\", 1]",
        "[\"a\"",
        "[\"\\u00e9\\n\"]",
        "[a] [b]",
        "{\"a\": 1}",
        "'a b' \"c d\"",
        "a'b c'd",
        "\"a\\\"b\" 'c\\'d'",
        "\"C:\\Program Files\\x\"",
        "C:\\x\\y 'z\\\\'",
        "'unfinished arg",
        "'ends in \\",
        "'' \"\" x",
        "a\u{a0}b\u{2003}c\u{85}d",
        "é 'ü ö'",
    ]
    .map(str::to_owned)
    .to_vec();
    let parts = [
        "a", "b-", "é", " ", "  ", "\t", "\n", "'", "\"", "\\", "\\\\", "\\'", "\\\"", "[", "]",
        ",", "\u{a0}",
    ];
    inputs.extend(texts(1, 300, 10, &parts));
    // Blood's `trim` leaves a no-break space at the ends alone.
    inputs.retain(|raw| raw.trim() == raw.trim_ascii());
    inputs
        .iter()
        .map(|raw| json!({"raw": raw, "args": parse_override_args(Some(raw))}))
        .collect()
}

fn order() -> Value {
    let parts = [
        "0",
        "1",
        "2",
        "9",
        "10",
        "007",
        "+1",
        "beta",
        "alpha",
        "rc1",
        ".",
        ".",
        ".",
        "-",
        "",
        "99999999999999999999",
    ];
    let mut pairs = vec![
        ("2.1.9".to_owned(), "2.1.10".to_owned()),
        ("1.0.0-beta".to_owned(), "1.0.0".to_owned()),
        ("1.0.0-beta.2".to_owned(), "1.0.0-beta.10".to_owned()),
        ("1.0.0".to_owned(), "1.0.0.1".to_owned()),
    ];
    let (left, right) = (texts(2, 300, 7, &parts), texts(3, 300, 7, &parts));
    pairs.extend(left.into_iter().zip(right));
    pairs
        .iter()
        .map(|(a, b)| json!({"a": a, "b": b, "order": compare_versions(a, b) as i8}))
        .collect()
}

fn no_proxy() -> Value {
    let parts = [
        "localhost",
        "LocalHost",
        "127.0.0.1",
        "::1",
        ".corp.example",
        "10.0.0.0/8",
        "*",
        ",",
        ",",
        ",",
        " ",
    ];
    let mut inputs = texts(4, 60, 8, &parts);
    inputs.push(String::new());
    inputs
        .iter()
        .map(|raw| json!({"raw": raw, "merged": merge_loopback_no_proxy(Some(raw))}))
        .collect()
}

fn overrides() -> Value {
    let mut out = Vec::new();
    for bin in [None, Some(""), Some("  "), Some(" /opt/claude ")] {
        for command in [None, Some(" "), Some("claude")] {
            let mut env = HashMap::new();
            if let Some(v) = bin {
                env.insert("COWORK_CLAUDE_SDK_BIN".to_owned(), v.to_owned());
            }
            if let Some(v) = command {
                env.insert("COWORK_CLAUDE_SDK_COMMAND".to_owned(), v.to_owned());
            }
            out.push(json!({"env": env, "command": claude_sdk_override(&env)}));
        }
    }
    json!(out)
}

fn logins() -> Value {
    [
        "",
        "sk-ant-api03-x",
        "sk-ant-oat01-x",
        "  sk-ant-oat01-x\n",
        "SK-ANT-OAT",
        "xsk-ant-oat",
    ]
    .iter()
    .map(|s| json!({"secret": s, "login": claude_sdk_uses_oauth_token(Some(s))}))
    .collect()
}
