//! The Blood port (`blood/sign_in`) must do the same as this file, `catalog.rs` and `codex_app_server/connectors.rs`
//! with the same input.
//!
//! `tests/fixtures/interop/sign_in.json` holds inputs and what Rust makes of them, and
//! `blood/sign_in/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again. What Blood does
//! differently on purpose isn't in here. `blood/sign_in/src/lib.blood` lists it.

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, object};
use crate::catalog::{
    CatalogBuildOptions, build_provider_statuses_for_workspaces, default_provider_auth_methods_for,
    mask_api_key, resolve_provider_auth_method, validate_structured_provider_config,
};
use crate::codex_app_server::{
    await_codex_chatgpt_login_completion, parse_codex_chatgpt_login_challenge,
};
use std::os::unix::fs::PermissionsExt;

#[tokio::test(flavor = "multi_thread")]
async fn blood_sign_in_cases_are_up_to_date() {
    check_fixture(
        "sign_in",
        &[
            ("methods", methods()),
            ("masks", masks()),
            ("values", values()),
            ("challenges", challenges()),
            ("completions", completions().await),
            ("statuses", statuses().await),
        ],
    );
}

fn methods() -> Value {
    ProviderName::ALL
        .into_iter()
        .map(|p| json!({"provider": p, "methods": default_provider_auth_methods_for(p)}))
        .collect()
}

fn text(dice: &mut Dice, longest: usize) -> String {
    let n = dice.roll(longest + 1);
    (0..n)
        .map(|_| *dice.pick(&['a', 'B', '7', '-', '_', '.', 'é', '🔑']))
        .collect()
}

fn masks() -> Value {
    let mut dice = Dice(3);
    (0..60)
        .map(|_| {
            let secret = text(&mut dice, 30);
            json!({"secret": secret, "mask": mask_api_key(&secret)})
        })
        .collect()
}

fn values() -> Value {
    let mut dice = Dice(5);
    let mut out = Vec::new();
    for id in ["aws_default", "aws_profile", "aws_keys", "api_key"] {
        let method = resolve_provider_auth_method(ProviderName::Bedrock, id).unwrap();
        for _ in 0..25 {
            let mut given = HashMap::new();
            for name in [
                "region",
                "profile",
                "accessKeyId",
                "secretAccessKey",
                "sessionToken",
                "apiKey",
                "other",
                "",
            ] {
                if dice.roll(5) > 0 {
                    let around = *dice.pick(&["", "", " ", "\n"]);
                    let value = *dice.pick(&["", "  ", "x", " two words ", "us-east-1", "é"]);
                    given.insert(format!("{around}{name}{around}"), value.to_owned());
                }
            }
            let made =
                match validate_structured_provider_config(ProviderName::Bedrock, &method, &given) {
                    Ok(kept) => json!({"saved": kept}),
                    Err(message) => json!({"error": message}),
                };
            // `Value` sorts them, or each run would write another order.
            out.push(json!({"method": id, "values": given, "made": made}));
        }
    }
    Value::Array(out)
}

fn challenges() -> Value {
    let mut answers = vec![
        json!({}),
        json!(null),
        json!({"authUrl": 1, "loginId": "l"}),
        json!({"authUrl": null, "url": "https://a.example/", "loginId": "l"}),
        json!({"url": " https://a.example/x ", "id": " l2 "}),
        json!({"authUrl": "https://a.example/", "loginId": " "}),
        json!({"authUrl": "https://a.example/"}),
        json!({"authUrl": "https://a.example/", "loginId": 7}),
    ];
    for url in [
        "https://auth.openai.com/oauth/authorize?response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&state=a@b",
        "http://LOCALHOST/callback",
        "HTTPS://a.example",
        "",
        "   ",
        "not-a-url",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://a.example/a\nb",
        "https://a.example/a\r\n",
        "https://a.example/a\u{0}b",
        "https://a.example/a\tb",
        "https://a.example/a\u{85}b",
        "http://localhost.evil.example/",
        "http://[::2]/",
        "https://",
        "--help",
    ] {
        answers.push(json!({"authUrl": url, "loginId": "l"}));
    }
    let mut dice = Dice(7);
    for _ in 0..120 {
        let url = [
            *dice.pick(&["https://", "https://", "http://", "ftp://", "data:"]),
            *dice.pick(&["", "", "", "user@", "user:secret@", ":secret@"]),
            *dice.pick(&[
                "a.example",
                "localhost",
                "127.0.0.1",
                "[::1]",
                "127.0.0.2",
                "169.254.169.254",
                "192.168.1.1",
            ]),
            *dice.pick(&["", ":8443", ":1", ":99999", ":x"]),
            *dice.pick(&["", "/", "/a?b=c", "?x=1", "#f", "/a@b"]),
        ]
        .concat();
        answers.push(json!({"authUrl": url, "loginId": "l"}));
    }
    answers
        .into_iter()
        .map(|answer| {
            let made = match parse_codex_chatgpt_login_challenge(&answer) {
                Ok(c) => json!({"id": c.login_id, "url": c.auth_url}),
                Err(e) => json!({"error": e.message}),
            };
            json!({"answer": answer, "made": made})
        })
        .collect()
}

/// Sends the notifications in `$1`, and answers `account/read` with `$2`.
const FAKE_CODEX: &str = r#"
while read -r line; do
  id=${line#\{\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"method":"begin"'*) printf '{"id":%s,"result":{}}\n%s\n' "$id" "$1" ;;
    *'"method":"account/read"'*) printf '{"id":%s,"result":%s}\n' "$id" "$2" ;;
  esac
done
"#;

async fn completions() -> Value {
    let done = |params: Value| json!({"method": "account/login/completed", "params": params});
    let good = done(json!({"loginId": "l", "success": true, "error": null}));
    let account = json!({"account": {"type": "chatgpt", "email": " a@b.example ", "planType": "plus"}, "requiresOpenaiAuth": true});
    let mut out = Vec::new();
    for (notices, answer) in [
        (json!([good]), account.clone()),
        (
            json!([
                {"method": "account/updated", "params": {"authMode": null}},
                {"method": "account/login/completed"},
                done(json!({"loginId": "other", "success": false, "error": "no"})),
                done(json!({"success": true})),
                good,
            ]),
            json!({"account": {"type": "chatgpt", "email": null}}),
        ),
        (json!([good]), json!({"account": null})),
        (json!([good]), json!({"account": []})),
        (json!([good]), json!({"account": {"email": " "}})),
        (
            json!([done(
                json!({"loginId": "l", "success": false, "error": " Login was not completed "})
            )]),
            account.clone(),
        ),
        (
            json!([done(
                json!({"loginId": "l", "success": false, "error": " "})
            )]),
            account.clone(),
        ),
        (json!([done(json!({"loginId": "l"}))]), account.clone()),
        (
            json!([done(json!({"loginId": "l", "success": "true"}))]),
            account.clone(),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<String> = notices
            .as_array()
            .unwrap()
            .iter()
            .map(Value::to_string)
            .collect();
        let args = ["-c", FAKE_CODEX, "codex", &lines.join("\n")].map(String::from);
        let args = [args.as_slice(), &[answer.to_string()]].concat();
        let env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
        let client =
            CodexAppServerClient::spawn_with_env("/bin/sh", &args, dir.path(), env, None, None)
                .await
                .unwrap();
        let mut heard = client.subscribe_notifications();
        client.request("begin", None).await.unwrap();
        let made = await_codex_chatgpt_login_completion(
            &client,
            dir.path(),
            "l",
            &mut heard,
            Duration::from_secs(20),
        )
        .await;
        client.close().await;
        let made = match made {
            Ok(a) => json!({"email": a.email, "plan": a.plan_type}),
            Err(e) => json!({"error": e.message}),
        };
        out.push(json!({"notices": notices, "account": answer, "made": made}));
    }
    Value::Array(out)
}

/// Plays all three programs, each of which says that somebody is signed in.
const SIGNED_IN: &str = r#"#!/bin/sh
case "$*" in
  *models*) echo a-model; exit 0 ;;
  *'auth status'*) echo '{"loggedIn":true,"authMethod":"claude.ai"}'; exit 0 ;;
esac
while read -r line; do
  id=${line#\{\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"method":"account/read"'*) printf '{"id":%s,"result":{"account":{"type":"chatgpt"}}}\n' "$id" ;;
  esac
done
"#;

async fn statuses() -> Value {
    let saved = |provider: &str, entry: Value| {
        let mut entry = object(&entry);
        entry.insert("service".into(), json!(provider));
        entry.insert("updatedAt".into(), json!(TIME));
        json!({provider: entry})
    };
    let key = "key-0123456789-0123456789";
    let api_key = json!({"mode": "api_key", "methodId": "api_key", "apiKey": key});
    let mut out = Vec::new();
    for (services, tools, env, own, codex_account) in [
        (json!({}), json!(null), json!({}), false, false),
        (json!({}), json!(null), json!({}), true, false),
        (json!({}), json!(null), json!({}), true, true),
        (json!({}), json!(null), json!({}), false, true),
        (
            saved("openai", api_key.clone()),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            saved("google", json!({"mode": "api_key", "apiKey": "short"})),
            json!({"exa": key, "parallel": " ", "perplexity": "twelve-chars"}),
            json!({}),
            false,
            false,
        ),
        (
            json!({}),
            json!({"exa": key}),
            json!({"GEMINI_API_KEY": "k", "OPENAI_API_KEY": " "}),
            false,
            false,
        ),
        (
            saved("together", json!({"mode": "api_key", "apiKey": " "})),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            saved("together", json!({"mode": "oauth"})),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            saved(
                "together",
                json!({"mode": "oauth_pending", "methodId": "m"}),
            ),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            saved("together", json!({"mode": "credentials"})),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            json!({}),
            json!(null),
            json!({"COWORK_ANTIGRAVITY_ADC": "1"}),
            true,
            false,
        ),
        (
            json!({}),
            json!(null),
            json!({"GEMINI_API_KEY": "k"}),
            true,
            false,
        ),
        (
            saved(
                "bedrock",
                json!({"mode": "credentials", "methodId": "aws_keys", "values": {
                    "region": " us-east-1 ", "accessKeyId": "AKIA56789", "secretAccessKey": key, "sessionToken": "twelve-chars",
                }}),
            ),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            saved(
                "bedrock",
                json!({"mode": "credentials", "methodId": "api_key", "values": {"region": "eu-west-1", "apiKey": "short", "accessKeyId": "AKIA5678"}}),
            ),
            json!(null),
            json!({}),
            false,
            false,
        ),
        (
            json!({}),
            json!(null),
            json!({"AWS_ACCESS_KEY_ID": "a", "AWS_SECRET_ACCESS_KEY": "b", "AWS_REGION": "us-east-1"}),
            false,
            false,
        ),
        (
            saved(
                "bedrock",
                json!({"mode": "credentials", "methodId": "aws_keys", "values": {"region": "r"}}),
            ),
            json!(null),
            json!({}),
            false,
            false,
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let auth = home.path().join(".cowork/auth");
        std::fs::create_dir_all(auth.join("codex-cli")).unwrap();
        let mut store = json!({"version": 1, "updatedAt": TIME, "services": services});
        if !tools.is_null() {
            store["toolApiKeys"] = tools;
        }
        std::fs::write(auth.join("connections.json"), store.to_string()).unwrap();
        if codex_account {
            std::fs::write(auth.join("codex-cli/auth.json"), "{}").unwrap();
        }
        let mut all: HashMap<String, String> = serde_json::from_value(env.clone()).unwrap();
        all.insert("HOME".into(), home.path().to_string_lossy().into_owned());
        all.insert("PATH".into(), "/usr/bin:/bin".into());
        all.insert("AWS_EC2_METADATA_DISABLED".into(), "true".into());
        // Or the programs that this computer has would be asked.
        let program = home.path().join("program");
        let says = if own {
            SIGNED_IN
        } else {
            "#!/bin/sh\nexit 1\n"
        };
        std::fs::write(&program, says).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["CODEX_APP_SERVER", "CLAUDE_SDK", "ANTIGRAVITY_ACP"] {
            all.insert(
                format!("COWORK_{name}_BIN"),
                program.to_string_lossy().into_owned(),
            );
        }
        let options = CatalogBuildOptions {
            built_in_dir: home.path().to_owned(),
            homedir: home.path().to_owned(),
            env: all,
            provider_options: None,
            refresh: false,
            discovery_timeout_ms: Some(1),
            // LM Studio may run at its usual address.
            base_url_overrides: HashMap::from([(
                ProviderName::Lmstudio,
                "http://127.0.0.1:1".to_owned(),
            )]),
        };
        let made: Vec<Value> = build_provider_statuses_for_workspaces(&options, false, &[])
            .await
            .into_iter()
            .filter(|s| s.provider != ProviderName::Lmstudio && s.mode != "missing")
            .map(|s| {
                let mut s = object(&serde_json::to_value(s).unwrap());
                s.remove("checkedAt");
                Value::Object(s)
            })
            .collect();
        out.push(json!({"store": store, "env": env, "own": own, "codexAccount": codex_account, "statuses": made}));
    }
    Value::Array(out)
}
