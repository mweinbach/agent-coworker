//! The Blood port (`blood/runtime_core`, `blood/runtimes`) must do the same as this crate.
//!
//! `fixtures/interop/environments.json` holds inputs and what Rust makes of them, and `runtimes.json`
//! holds small runtimes that Rust packed and signed. `blood/runtimes/src/interop_tests.blood` goes
//! through both. Set `COWORK_WRITE_INTEROP_FIXTURE=1` to write them again.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use cowork_env::{
    PreparedRuntime, RuntimePackId, RuntimePaths, ShellEnvOptions, ShellPlanOptions,
    UvEnvironmentPaths, build_canonical_shell_env, build_non_login_shell_plan_with,
    build_signed_v1_zip_fixture, build_signed_v2_pack_tar_zst_fixture, checksum_from_text,
    ed25519_public_key_bytes_from_seed, extract_v1_zip_archive, extract_v2_tar_zst_archive,
    redact_secrets, runtime_release_tag,
};
use data_encoding::{BASE64, HEXLOWER};
use serde_json::{Value, json};

const SEED: [u8; 32] = [9; 32];
const KEY_ID: &str = "interop-key";
const VERSION: &str = "2026-01-02";
/// No test computer has to be one of these. Blood is told that it is.
const ASSET: &str = "linux-x86";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(name)
}

fn is_writing() -> bool {
    std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some()
}

fn runtime() -> PreparedRuntime {
    let root = PathBuf::from("/home/a b/.cowork/runtime/2026-01-02");
    PreparedRuntime {
        version: VERSION.to_owned(),
        asset: ASSET.to_owned(),
        installed_packs: vec!["core".to_owned(), "python-wheels".to_owned()],
        paths: RuntimePaths {
            bin: root.join("dependencies/bin"),
            node: root.join("dependencies/node/bin/node"),
            python: root.join("dependencies/python/bin/python3"),
            git: Some(root.join("dependencies/git/bin/git")),
            node_modules: root.join("node_modules"),
            node_resolver: root.join("cowork/node-resolver/register.mjs"),
            uv: Some(root.join("dependencies/bin/uv")),
            wheelhouse: Some(root.join("wheels")),
        },
        root_dir: root,
    }
}

fn environments() -> Vec<Value> {
    let bases: [&[(&str, &str)]; 5] = [
        &[],
        &[
            ("PATH", "/usr/bin:/opt/x: :/usr/bin"),
            ("HOME", "/home/a"),
            ("USER", "a.b c"),
        ],
        &[
            ("PATH", "/bin"),
            ("NODE_PATH", "/n"),
            ("NODE_OPTIONS", "--max-old-space-size=4096"),
            ("COWORK_DESKTOP_PARENT_MANAGED", "1"),
            ("OPENAI_API_KEY", "x"),
            ("LANG", "de_DE.UTF-8"),
            ("LOGNAME", "me"),
        ],
        &[
            ("PATH", ""),
            ("UV_CACHE_DIR", "/mine"),
            ("VIRTUAL_ENV", "/venv"),
        ],
        &[
            ("Path", r#"C:\Windows;"C:\a;b";C:\windows"#),
            ("SystemRoot", r"C:\Windows"),
        ],
    ];
    let extras: [&[(&str, &str)]; 3] = [
        &[],
        &[("A", "1"), ("MY_TOKEN", "x"), ("PATH", "/extra")],
        &[
            ("cowork_desktop_parent_managed", "1"),
            ("MAX_TOKENIZER_SIZE", "5"),
            ("AWS_PROFILE", "p"),
        ],
    ];
    let runtime = runtime();
    let uv = UvEnvironmentPaths {
        cache_dir: "/c/cache/uv".into(),
        venv_dir: Some("/scratch/venv".into()),
        venv_bin_dir: Some("/scratch/venv/bin".into()),
        python_executable: "/scratch/venv/bin/python3".into(),
        offline: true,
        wheelhouse_dir: Some("/wheels".into()),
    };
    let map = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let mut out = Vec::new();
    for base in bases {
        for extra in extras {
            for (platform, with_runtime, with_uv, sandboxed) in [
                ("linux", false, false, false),
                ("linux", true, false, true),
                ("linux", true, true, false),
                ("darwin", false, true, true),
                ("darwin", true, false, false),
                // Paths of Windows can only be taken apart on Windows.
                ("win32", false, false, false),
                ("win32", false, false, true),
            ] {
                let env = build_canonical_shell_env(ShellEnvOptions {
                    base_env: &map(base),
                    runtime: with_runtime.then_some(&runtime),
                    uv_env: with_uv.then_some(&uv),
                    extra_env: Some(&map(extra)),
                    platform,
                    sandboxed,
                    cowork_home: (platform != "win32").then_some(Path::new("/home/a/.cowork")),
                });
                out.push(json!({
                    "base": base, "extra": extra, "platform": platform, "runtime": with_runtime,
                    "python": with_uv, "sandboxed": sandboxed,
                    "env": env.into_iter().collect::<BTreeMap<_, _>>(),
                }));
            }
        }
    }
    out
}

fn plans() -> Vec<Value> {
    let long = "echo x\n".repeat(3_000);
    let mut out = Vec::new();
    for command in ["ls", "echo \"$HOME\" 'ä'\nexit 3", "", long.as_str()] {
        for platform in ["linux", "win32"] {
            let plan = build_non_login_shell_plan_with(
                command,
                &HashMap::new(),
                platform,
                ShellPlanOptions {
                    temp_dir: Some("C:\\t"),
                    script_id: Some("1"),
                },
            );
            let mut args = plan.args;
            if plan.temp_script.is_some() {
                args.pop();
            }
            out.push(json!({
                "command": command, "platform": platform, "args": args,
                "programs": plan.candidates.iter().map(|c| &c.program).collect::<Vec<_>>(),
                "script": plan.temp_script.map(|s| s.content),
            }));
        }
    }
    out
}

fn redactions() -> Vec<Value> {
    // Put together here, so that nothing takes them for real ones.
    let word = "a1B2".repeat(8);
    [
        "nothing to hide, token count 5".to_owned(),
        format!("https://me:{word}@example.com/x and http://example.com:80/@a"),
        format!("Authorization: Bearer {word}; next"),
        format!("authorization: basic {word}"),
        format!("bearer gh{}_{word}", "p"),
        format!("key sk{}{word}!", "-ant-"),
        format!("npm{}{word} and AKI{}ABCDEFGHIJKLMNOP", "_", "A"),
        "OPENAI_API_KEY=abc my_token = x&y=1 PASSWORD=".to_owned(),
        format!(
            "-----BEGIN RSA {0} KEY-----\n{word}\n-----END RSA {0} KEY-----\nafter",
            "PRIVATE"
        ),
    ]
    .iter()
    .map(|text| json!({ "text": text, "made": redact_secrets(text) }))
    .collect()
}

fn checksums() -> Vec<Value> {
    let (a, b) = ("ab".repeat(32), "CD".repeat(32));
    [
        a.clone(),
        format!("{a}  f.zip\n"),
        format!("{a} *f.zip"),
        format!("# sums\n\n{a}  g.zip\n{b}  ./dist/f.zip\n"),
        format!("{a}  g.zip"),
        format!("{b}\n{a}  f.zip"),
        format!("{a}\n{b}"),
        format!("{}  f.zip", &a[2..]),
        "xyz".to_owned(),
        String::new(),
    ]
    .iter()
    .map(|text| json!({ "text": text, "made": checksum_from_text(text, "f.zip").ok() }))
    .collect()
}

fn versions() -> Vec<Value> {
    [
        "2026-01-02",
        "2026-01-02.1",
        "2026-1-2",
        "1.2.3",
        "",
        " 2026-01-02",
        "../x",
        "2026-01-02/..",
        "2026-01-02-a",
        "latest",
        "2026-13-40",
        "2026-01-02.",
        "2026-01-02.x",
        "2026-01-02_1",
    ]
    .iter()
    .map(|text| json!({ "text": text, "made": runtime_release_tag(text).ok() }))
    .collect()
}

#[test]
fn blood_environment_cases_are_up_to_date() {
    let lists = [
        ("environments", environments()),
        ("plans", plans()),
        ("redactions", redactions()),
        ("checksums", checksums()),
        ("versions", versions()),
    ];
    let path = fixture("environments.json");
    // One case per line, so a change shows which ones it is about.
    let lists: Vec<String> = lists
        .iter()
        .map(|(name, cases)| {
            let lines: Vec<String> = cases.iter().map(Value::to_string).collect();
            format!("\"{name}\": [\n{}\n]", lines.join(",\n"))
        })
        .collect();
    let text = format!("{{\n{}\n}}\n", lists.join(",\n"));
    if is_writing() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap();
    if let Some(difference) = first_difference(&kept, &text) {
        panic!(
            "Rust no longer does what {} says. If that is right, write it again and run the Blood tests.\n{difference}",
            path.display()
        );
    }
}

/// Writes `files` below `dir`. Those with a `#!` can be started.
fn put(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        let mode = if text.starts_with("#!") { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn write_runtimes(path: &Path) {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("staging");
    let program = "#!/bin/sh\necho ok\n";
    put(
        &staging,
        &[
            ("dependencies/node/bin/node", program),
            ("dependencies/python/bin/python3.12", program),
            ("dependencies/python/bin/python3", program),
            ("dependencies/bin/uv", program),
            (
                "node_modules/a/index.js",
                &"module.exports = 1\n".repeat(200),
            ),
            ("node_modules/a/empty.js", ""),
            ("node_modules/a/ä ö.js", "2"),
            ("cowork/node-resolver/register.mjs", "// nothing"),
            ("wheels/a.whl", "a"),
        ],
    );
    let encoded = |pack: Option<RuntimePackId>| {
        let out = tmp.path().join("archive");
        match pack {
            None => build_signed_v1_zip_fixture(&staging, VERSION, ASSET, KEY_ID, &SEED, &out),
            Some(id) => build_signed_v2_pack_tar_zst_fixture(
                &staging, id, VERSION, ASSET, KEY_ID, &SEED, &out,
            ),
        }
        .unwrap();
        BASE64.encode(&std::fs::read(&out).unwrap())
    };
    // The helper for ZIP files writes a link as a file, and nobody could install that.
    let zip = encoded(None);
    let python = staging.join("dependencies/python/bin/python3");
    std::fs::remove_file(&python).unwrap();
    std::os::unix::fs::symlink("python3.12", &python).unwrap();
    let made = json!({
        "keyId": KEY_ID,
        "key": HEXLOWER.encode(&ed25519_public_key_bytes_from_seed(&SEED)),
        "zip": zip,
        "core": encoded(Some(RuntimePackId::Core)),
        "wheels": encoded(Some(RuntimePackId::PythonWheels)),
    });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{{\"runtimes\": [\n{made}\n]}}\n")).unwrap();
}

/// They have the time in them, so they are only written again when asked for.
#[test]
fn blood_runtimes_can_still_be_unpacked() {
    let path = fixture("runtimes.json");
    if is_writing() {
        write_runtimes(&path);
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    for name in ["zip", "core", "wheels"] {
        let archive = tmp.path().join(name);
        let text = saved["runtimes"][0][name].as_str().unwrap();
        std::fs::write(&archive, BASE64.decode(text.as_bytes()).unwrap()).unwrap();
        let out = tmp.path().join(format!("{name}-out"));
        if name == "zip" {
            extract_v1_zip_archive(&archive, &out).unwrap();
        } else {
            extract_v2_tar_zst_archive(&archive, &out).unwrap();
        }
        assert!(
            out.join(if name == "zip" {
                "runtime.json"
            } else {
                "pack.json"
            })
            .is_file()
        );
    }
}

/// The first line that differs, which names the case.
fn first_difference(kept: &str, made: &str) -> Option<String> {
    let (mut kept, mut made) = (kept.lines(), made.lines());
    loop {
        match (kept.next(), made.next()) {
            (None, None) => return None,
            (a, b) if a == b => {}
            (a, b) => return Some(format!("  kept {a:?}\n  made {b:?}")),
        }
    }
}
