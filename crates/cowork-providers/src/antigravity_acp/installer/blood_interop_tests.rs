//! The Blood port (`blood/agent_releases`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/antigravity_releases.json` holds inputs and what Rust makes of them, and
//! `blood/agent_releases/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/agent_releases/src/lib.blood` lists it.

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture};

#[test]
fn blood_antigravity_release_cases_are_up_to_date() {
    check_fixture(
        "antigravity_releases",
        &[
            ("versions", versions()),
            ("older", older()),
            ("urls", urls()),
            ("settings", settings()),
            ("manifests", manifests()),
            ("keys", keys()),
        ],
    );
}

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

const VERSION_PARTS: [&str; 17] = [
    "agy",
    "version",
    " ",
    " ",
    "\n",
    "v",
    "1.5.0",
    "1.6.3",
    "10.0.2",
    "1",
    ".",
    ".",
    "-",
    "beta",
    "é",
    "4821414830800896",
    "99999999999999999999.1.1",
];

fn versions() -> Value {
    let mut inputs: Vec<String> = [
        "agy version 1.5.18",
        "v1.5.19-4821414830800896",
        "1..5.19",
        ".1.5.19",
        "1.5",
        "vv1.2.3.4",
    ]
    .map(str::to_owned)
    .to_vec();
    inputs.extend(texts(6, 300, 9, &VERSION_PARTS));
    inputs
        .iter()
        .map(|s| json!({"printed": s, "version": parse_version(s)}))
        .collect()
}

fn older() -> Value {
    let (left, right) = (
        texts(7, 200, 4, &VERSION_PARTS),
        texts(8, 200, 4, &VERSION_PARTS),
    );
    left.iter()
        .zip(&right)
        .map(|(a, b)| json!({"installed": a, "latest": b, "older": version_is_older(a, b)}))
        .collect()
}

fn url_texts() -> Vec<String> {
    let mut out = Vec::new();
    for scheme in ["https://", "http://", "HTTPS://", "ftp://", "file://", ""] {
        for host in [
            "storage.googleapis.com",
            "Storage.GoogleAPIs.com",
            "storage.googleapis.com:8443",
            "storage.googleapis.com.evil.example",
            "dl.google.com",
            "antigravity.google",
            "cli.antigravity.google",
            "notantigravity.google",
            "r1.gvt1.com",
            "gvt1.com",
            "user@storage.googleapis.com",
            "user:pw@localhost",
            "@localhost",
            "antigravity-cli-auto-updater-974169037036.us-central1.run.app",
            "antigravity-cli-auto-updater-974169037036.us-central1.run.app:443",
            "antigravity-cli-auto-updater-974169037036.us-central1.run.app:8443",
            "other.us-central1.run.app",
            "evil.example",
            "127.0.0.1:8080",
            "127.1",
            "127.0.0.2",
            "[::1]:80",
            "[::2]",
            "localhost",
            "LOCALHOST:1",
            "localhost.evil.example",
            "",
        ] {
            out.push(format!("{scheme}{host}/a/cli.tar.gz"));
        }
    }
    out.extend(
        [
            "not a url",
            "",
            "  https://dl.google.com/x  ",
            "https://dl.google.com/a\nb",
            "https://dl.google.com/a\u{7f}",
            "https://dl.google.com/a\u{85}b",
            "https:dl.google.com",
            "https://dl.google.com\\@evil.example/",
            "https://dl.google.com?x#y",
        ]
        .map(str::to_owned),
    );
    out
}

fn urls() -> Value {
    url_texts()
        .iter()
        .map(|raw| {
            // A redirect has gone through the parser before it is looked at.
            let parsed = validate_antigravity_url(raw, true);
            json!({
                "url": raw,
                "tls": validate_antigravity_url(raw, false).is_some(),
                "tls_or_here": parsed.is_some(),
                "releases": parsed.as_ref().is_some_and(|u| antigravity_download_url_is_allowlisted(u.as_str())),
                "manifests": parsed.as_ref().is_some_and(antigravity_manifest_redirect_is_allowlisted),
            })
        })
        .collect()
}

fn env_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn settings() -> Value {
    let mut envs = vec![HashMap::new()];
    for mode in ["auto", " System ", "MANAGED", "download", "other", ""] {
        envs.push(env_of(&[("COWORK_ANTIGRAVITY_ACP_RUNTIME", mode)]));
    }
    for version in ["", " 1.5.32 ", "latest", "Latest ", "1.6"] {
        envs.push(env_of(&[("COWORK_ANTIGRAVITY_ACP_VERSION", version)]));
    }
    for on in ["1", "true", " YES ", "on", "0", "no", ""] {
        envs.push(env_of(&[("AGY_ADC_AUTH", on)]));
        envs.push(env_of(&[("COWORK_ANTIGRAVITY_ADC", on)]));
    }
    for base in [
        "",
        " ",
        "https://mirror.example/agy/",
        " https://mirror.example/agy// ",
        "http://127.0.0.1:9/x",
        "http://localhost",
        "http://mirror.example",
        "https://user@mirror.example",
        "nonsense",
        "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/",
    ] {
        envs.push(env_of(&[("COWORK_ANTIGRAVITY_MANIFEST_BASE_URL", base)]));
    }
    envs.iter()
        .map(|env| {
            let opts = AntigravityAcpInstallOptions::from_env(env);
            json!({
                "env": env,
                "mode": antigravity_runtime_mode(env).as_str(),
                "version": requested_version_override(env),
                "adc": antigravity_adc_requested(env),
                "official": opts.uses_official_source(),
                "url": validate_antigravity_url(&opts.manifest_base_url, true)
                    .map(|base| format!("{}/manifests/linux_amd64.json", base.as_str().trim_end_matches('/'))),
            })
        })
        .collect()
}

/// What reading `text` gives, from Google's server or from one on this computer.
fn manifest(text: &str, official: bool) -> Value {
    let env = if official {
        HashMap::new()
    } else {
        env_of(&[("COWORK_ANTIGRAVITY_MANIFEST_BASE_URL", "http://127.0.0.1:9")])
    };
    let opts = AntigravityAcpInstallOptions::from_env(&env);
    let read = serde_json::from_str::<AntigravityAcpRelease>(text)
        .map_err(|_| "Failed to parse Antigravity ACP manifest: ".to_owned())
        .and_then(|release| {
            validate_release_for_source(
                &release,
                opts.uses_official_source(),
                opts.allows_insecure_http(),
            )?;
            Ok(json!({
                "version": release.version.trim(),
                "url": release.url.trim(),
                "sha512": release.sha512.trim(),
                "fetched_at": release.fetched_at,
            }))
        });
    match read {
        Ok(release) => json!({"text": text, "official": official, "release": release}),
        Err(e) => json!({"text": text, "official": official, "error": e}),
    }
}

fn manifests() -> Value {
    let sum = "aB3".repeat(43)[..128].to_owned();
    let versions = [
        json!("1.6.3"),
        json!(" 1.6.3-1\n"),
        json!("1.6.3+a_b"),
        json!(""),
        json!(" "),
        json!("1/2"),
        json!("..\\x"),
        json!("a..b"),
        json!(7),
        Value::Null,
    ];
    let sums = [
        json!(sum),
        json!(format!(" {sum}\n")),
        json!(sum[1..]),
        json!(format!("{}g", &sum[1..])),
        json!(format!("{sum}0")),
        json!(""),
        json!([]),
    ];
    let urls = url_texts();
    let mut dice = Dice(9);
    let mut out = Vec::new();
    for official in [true, false] {
        for text in ["", "null", "[]", "{}", "{", "\"x\""] {
            out.push(manifest(text, official));
        }
        for i in 0..250 {
            // Most of it has to be right, or everything fails for the first reason.
            let version = if dice.roll(4) == 0 {
                dice.pick(&versions).clone()
            } else {
                json!("1.6.3")
            };
            let sha512 = if dice.roll(4) == 0 {
                dice.pick(&sums).clone()
            } else {
                json!(sum)
            };
            let url = if i % 2 == 0 {
                "https://storage.googleapis.com/agy/1.6.3/cli.tar.gz"
            } else {
                dice.pick(&urls)
            };
            let mut release =
                json!({"version": version, "url": url, "sha512": sha512, "extra": [1]});
            match dice.roll(4) {
                0 => release["fetched_at"] = json!(1_700_000_000),
                1 => release["fetched_at"] = Value::Null,
                2 => {
                    let missing = *dice.pick(&["version", "url", "sha512"]);
                    if dice.roll(4) == 0 {
                        release.as_object_mut().unwrap().remove(missing);
                    }
                }
                _ => {}
            }
            out.push(manifest(&release.to_string(), official));
        }
    }
    json!(out)
}

/// Not the ones for musl, which Google doesn't publish.
fn keys() -> Value {
    let mut out = Vec::new();
    for platform in ["darwin", "linux", "win32"] {
        for arch in ["x64", "arm64"] {
            let target = ManagedRuntimeTarget::new(platform, arch, false).unwrap();
            out.push(json!({"platform": platform, "arch": arch, "key": antigravity_platform_key(&target).unwrap()}));
        }
    }
    json!(out)
}
