#![cfg(windows)]

//! Live Windows Microsoft Execution Containers (MXC / PSEC) enforcement integration test.
//!
//! When the host Windows build provides native PSEC (`ProcessContainer`) support, verifies real
//! kernel enforcement across workspace writes, outside write denials, `.git`/`.cowork` write
//! protection (read ok, write denied), credential `denied_paths` protection, `read-only` mode,
//! and `network: false`. When the host build lacks PSEC, verifies fail-closed `SANDBOX_REQUIRED`
//! gating for `require_backend` and hard-floor policies.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use cowork_config::canonicalize_sync;
use cowork_sandbox::{
    SandboxCommand, SandboxErrorCode, SandboxExecutionRequest, SandboxManager, SandboxPolicy,
    SandboxRunner, SandboxType,
};

fn ps_command(script: &str) -> SandboxCommand {
    SandboxCommand::new(
        "powershell.exe",
        ["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

fn host_env_with_secret() -> HashMap<String, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    env.insert("OPENAI_API_KEY".to_owned(), "sk-never-leak".to_owned());
    env
}

async fn run_req(req: SandboxExecutionRequest) -> cowork_sandbox::SandboxExecutionResult {
    SandboxRunner::default()
        .run_with_approval(
            req,
            None,
            None::<fn(Option<&str>) -> std::future::Ready<bool>>,
        )
        .await
}

fn new_req(
    script: &str,
    policy: SandboxPolicy,
    cwd: &Path,
    env: &HashMap<String, String>,
) -> SandboxExecutionRequest {
    let mut req = SandboxExecutionRequest::new(ps_command(script), policy, cwd);
    req.require_backend = true;
    req.timeout = Some(Duration::from_secs(30));
    req.env_source = Some(env.clone());
    req
}

/// Looks `name` up in `env` the way Windows does, ignoring case.
fn env_value<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Prints the host facts the sandbox policy is built from, on every run. On some Windows arm64
/// CI runners every launch is refused with `CreateProcessSecurityEnvironment failed (HRESULT =
/// 0x8007000F)` (`ERROR_INVALID_DRIVE`), on the same code and runner image that pass on other
/// runners; the refusal lasts for minutes and does not depend on how long the host has been up.
/// A refusing run can only be told from an accepting one if both print the same facts.
fn report_host(cwd: &Path, env: &HashMap<String, String>) {
    let tag = "[windows_mxc_live] host:";
    eprintln!(
        "{tag} cwd={cwd:?} current_dir={:?} current_exe={:?}",
        std::env::current_dir(),
        std::env::current_exe()
    );
    for name in [
        "TEMP",
        "TMP",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramData",
        "SystemRoot",
        "SystemDrive",
        "HOMEDRIVE",
        "HOMEPATH",
        "COWORK_HOME",
    ] {
        eprintln!("{tag} {name}={:?}", env_value(env, name));
    }
    let drive_roots: Vec<String> = (b'A'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|root| Path::new(root).exists())
        .collect();
    eprintln!("{tag} existing drive roots: {drive_roots:?}");

    // Which variables name a location on which drive, and which of those drives is missing.
    let mut names_by_drive: std::collections::BTreeMap<char, Vec<&str>> = Default::default();
    for (name, value) in env {
        let bytes = value.as_bytes();
        if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            names_by_drive
                .entry(bytes[0].to_ascii_uppercase() as char)
                .or_default()
                .push(name);
        }
    }
    for (drive, names) in &mut names_by_drive {
        names.sort_unstable();
        let exists = Path::new(&format!("{drive}:\\")).exists();
        if exists && *drive == 'C' {
            eprintln!("{tag} {} variables start on C:", names.len());
        } else {
            eprintln!("{tag} variables starting on {drive}: (root exists: {exists}): {names:?}");
        }
    }

    let path_entries: Vec<&str> = env_value(env, "PATH")
        .unwrap_or("")
        .split(';')
        .filter(|entry| !entry.is_empty())
        .collect();
    let odd_entries: Vec<&str> = path_entries
        .iter()
        .copied()
        .filter(|entry| {
            let bytes = entry.as_bytes();
            let on_drive_letter = bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/');
            !on_drive_letter || !Path::new(entry).is_dir()
        })
        .collect();
    eprintln!(
        "{tag} PATH has {} entries; not an existing directory on a drive letter: {odd_entries:?}",
        path_entries.len()
    );
    let off_system_drive: Vec<&str> = path_entries
        .iter()
        .copied()
        .filter(|entry| !entry.as_bytes()[0].eq_ignore_ascii_case(&b'C'))
        .collect();
    eprintln!("{tag} PATH entries not on C: {off_system_drive:?}");

    // Uptime, hardware and every volume, mounted on a letter or not.
    let facts = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "'uptime_ms=' + [Environment]::TickCount; \
             Get-CimInstance Win32_ComputerSystem | Format-List Manufacturer,Model,NumberOfLogicalProcessors,TotalPhysicalMemory; \
             Get-CimInstance Win32_LogicalDisk | Format-Table -AutoSize DeviceID,DriveType,FileSystem,VolumeName,Size; \
             Get-CimInstance Win32_Volume | Format-Table -AutoSize DriveLetter,Name,FileSystem,DriveType,Capacity; \
             subst",
        ])
        .output();
    match facts {
        Ok(out) => {
            for line in String::from_utf8_lossy(&out.stdout)
                .lines()
                .chain(String::from_utf8_lossy(&out.stderr).lines())
                .filter(|line| !line.trim().is_empty())
            {
                eprintln!("{tag} {}", line.trim_end());
            }
        }
        Err(err) => eprintln!("{tag} could not query the host: {err}"),
    }
}

/// After a refused first launch, repeats it with one input changed at a time and prints each
/// outcome, to show which input the refusal depends on. It changes no result: the caller still
/// fails on the first launch.
async fn probe_first_launch_failure(
    first: &cowork_sandbox::SandboxExecutionResult,
    policy: &SandboxPolicy,
    cwd: &Path,
    env: &HashMap<String, String>,
) {
    let tag = "[windows_mxc_live] first launch failed:";
    eprintln!("{tag} {first:?}");

    let with = |changes: &[(&str, String)]| {
        let mut changed: HashMap<String, String> = env
            .iter()
            .filter(|(key, _)| {
                !changes
                    .iter()
                    .any(|(name, _)| key.eq_ignore_ascii_case(name))
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        for (name, value) in changes {
            changed.insert((*name).to_owned(), value.clone());
        }
        changed
    };
    let system_root = env_value(env, "SystemRoot")
        .unwrap_or("C:\\Windows")
        .to_owned();
    let system_path = format!(
        "{system_root}\\System32;{system_root};{system_root}\\System32\\WindowsPowerShell\\v1.0"
    );
    let long_temp = canonicalize_sync(&std::env::temp_dir())
        .to_string_lossy()
        .into_owned();
    let kept = [
        "SystemRoot",
        "SystemDrive",
        "windir",
        "ComSpec",
        "PATHEXT",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramData",
        "ProgramFiles",
        "HOMEDRIVE",
        "HOMEPATH",
        "USERNAME",
    ];
    let mut minimal: HashMap<String, String> = env
        .iter()
        .filter(|(key, _)| kept.iter().any(|name| key.eq_ignore_ascii_case(name)))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    minimal.insert("PATH".to_owned(), system_path.clone());
    minimal.insert("TEMP".to_owned(), long_temp.clone());
    minimal.insert("TMP".to_owned(), long_temp.clone());

    // A workspace next to the test's own working directory, which CI keeps on another drive
    // than the temporary folder.
    let other_drive = std::env::current_dir()
        .ok()
        .and_then(|dir| tempfile::tempdir_in(dir).ok());
    let other_ws = other_drive
        .as_ref()
        .map(|dir| canonicalize_sync(dir.path()));

    let script = "Write-Output 'probe-launch'";
    let mut probes: Vec<(&str, SandboxExecutionRequest)> = vec![
        (
            "same launch again",
            new_req(script, policy.clone(), cwd, env),
        ),
        (
            "PATH cut down to the system folders",
            new_req(
                script,
                policy.clone(),
                cwd,
                &with(&[("PATH", system_path.clone())]),
            ),
        ),
        (
            "TEMP and TMP as a long path",
            new_req(
                script,
                policy.clone(),
                cwd,
                &with(&[("TEMP", long_temp.clone()), ("TMP", long_temp.clone())]),
            ),
        ),
        (
            "environment cut down to system variables",
            new_req(script, policy.clone(), cwd, &minimal),
        ),
        (
            "read-only policy",
            new_req(script, SandboxPolicy::ReadOnly { network: false }, cwd, env),
        ),
    ];
    if let Some(other_ws) = &other_ws {
        probes.push((
            "workspace beside the working directory",
            new_req(
                script,
                SandboxPolicy::WorkspaceWrite {
                    writable_roots: vec![other_ws.clone()],
                    writable_root_kinds: HashMap::new(),
                    network: false,
                },
                other_ws,
                env,
            ),
        ));
    }
    for (name, req) in probes {
        let res = run_req(req).await;
        eprintln!(
            "{tag} probe {name:?}: exit_code={} error_code={:?} stdout={:?} stderr={:?}",
            res.exit_code,
            res.error_code,
            res.stdout.trim(),
            res.stderr
        );
    }

    // Every probe above runs in this process, which CI starts from another drive than the
    // temporary folder. These repeat one launch from a fresh process, moving one thing at a
    // time off that drive: the working directory, the environment, then the program file.
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(scratch) = cwd.parent() else {
        return;
    };
    let probe_ws = scratch.join("probe-ws");
    let _ = std::fs::create_dir_all(&probe_ws);
    let copied_exe = scratch.join("windows_mxc_live_probe.exe");
    let copied = std::fs::copy(&exe, &copied_exe);
    let home_drive = scratch
        .to_string_lossy()
        .chars()
        .next()
        .unwrap_or('C')
        .to_ascii_uppercase();
    let on_home_drive = |value: &str| {
        let bytes = value.as_bytes();
        !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
            || bytes[0].to_ascii_uppercase() as char == home_drive
    };
    let home_drive_env: HashMap<String, String> = env
        .iter()
        .filter_map(|(key, value)| {
            if key.eq_ignore_ascii_case("PATH") {
                let kept: Vec<&str> = value
                    .split(';')
                    .filter(|entry| !entry.is_empty() && on_home_drive(entry))
                    .collect();
                Some((key.clone(), kept.join(";")))
            } else {
                on_home_drive(value).then(|| (key.clone(), value.clone()))
            }
        })
        .collect();
    // A fresh process whose environment names nothing off the temporary folder's drive is
    // accepted, with the program file still on the other drive. The rest put one thing back at
    // a time: `PATH` entries on the other drive, the other variables that point there, a single
    // existing or missing folder there on `PATH`, and a workspace there.
    let path_key = env
        .keys()
        .find(|key| key.eq_ignore_ascii_case("PATH"))
        .cloned()
        .unwrap_or_else(|| "PATH".to_owned());
    let home_path = home_drive_env.get(&path_key).cloned().unwrap_or_default();
    let mut only_path_moved = env.clone();
    only_path_moved.insert(path_key.clone(), home_path.clone());
    let mut path_kept: HashMap<String, String> = home_drive_env.clone();
    if let Some(full_path) = env.get(&path_key) {
        path_kept.insert(path_key.clone(), full_path.clone());
    }
    let with_path_entry = |entry: &Path| {
        let mut changed = home_drive_env.clone();
        changed.insert(
            path_key.clone(),
            format!("{home_path};{}", entry.to_string_lossy()),
        );
        changed
    };
    let elsewhere = std::env::current_dir().ok();
    let existing_elsewhere = elsewhere.as_deref().map(with_path_entry);
    let missing_elsewhere = elsewhere
        .as_deref()
        .and_then(|dir| dir.ancestors().last())
        .map(|root| with_path_entry(&root.join("cowork-mxc-probe-missing")));

    let mut child_probes: Vec<(&str, &Path, &HashMap<String, String>, &Path)> = vec![
        (
            "fresh process, nothing moved but the working directory",
            &exe,
            env,
            &probe_ws,
        ),
        (
            "fresh process, environment moved",
            &exe,
            &home_drive_env,
            &probe_ws,
        ),
        (
            "fresh process, only PATH entries moved",
            &exe,
            &only_path_moved,
            &probe_ws,
        ),
        (
            "fresh process, everything moved but PATH",
            &exe,
            &path_kept,
            &probe_ws,
        ),
    ];
    if let Some(changed) = &existing_elsewhere {
        child_probes.push((
            "fresh process, environment moved, one existing folder elsewhere on PATH",
            &exe,
            changed,
            &probe_ws,
        ));
    }
    if let Some(changed) = &missing_elsewhere {
        child_probes.push((
            "fresh process, environment moved, one missing folder elsewhere on PATH",
            &exe,
            changed,
            &probe_ws,
        ));
    }
    if let Some(other_ws) = &other_ws {
        child_probes.push((
            "fresh process, environment moved, workspace elsewhere",
            &exe,
            &home_drive_env,
            other_ws,
        ));
    }
    match &copied {
        Ok(_) => child_probes.push((
            "fresh process, environment and program file moved",
            &copied_exe,
            &home_drive_env,
            &probe_ws,
        )),
        Err(err) => eprintln!("{tag} could not copy {exe:?} to {copied_exe:?}: {err}"),
    }
    for (name, program, child_env, child_ws) in child_probes {
        let out = std::process::Command::new(program)
            .args(["--ignored", "--exact", CHILD_PROBE_TEST, "--nocapture"])
            .current_dir(scratch)
            .env_clear()
            .envs(child_env)
            .env(CHILD_PROBE_WS_ENV, child_ws)
            .output();
        match out {
            Ok(out) => {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let lines: Vec<&str> = text
                    .lines()
                    .filter(|line| line.contains(CHILD_PROBE_TAG))
                    .collect();
                eprintln!("{tag} probe {name:?} ({program:?}, workspace {child_ws:?}): {lines:?}");
            }
            Err(err) => eprintln!("{tag} probe {name:?} ({program:?}) did not start: {err}"),
        }
    }
}

const CHILD_PROBE_TEST: &str = "child_probe_single_launch";
const CHILD_PROBE_WS_ENV: &str = "COWORK_MXC_LIVE_PROBE_WS";
const CHILD_PROBE_TAG: &str = "[windows_mxc_live] child probe:";

/// One sandbox launch in the workspace `COWORK_MXC_LIVE_PROBE_WS` names, printing its outcome.
/// [`probe_first_launch_failure`] runs it in a fresh process; it is ignored otherwise and never
/// fails.
#[tokio::test]
#[ignore = "run by probe_first_launch_failure in a child process"]
async fn child_probe_single_launch() {
    let Some(ws) = std::env::var_os(CHILD_PROBE_WS_ENV).map(std::path::PathBuf::from) else {
        return;
    };
    let env: HashMap<String, String> = std::env::vars().collect();
    let res = run_req(new_req(
        "Write-Output 'probe-launch'",
        SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![ws.clone()],
            writable_root_kinds: HashMap::new(),
            network: false,
        },
        &ws,
        &env,
    ))
    .await;
    println!(
        "{CHILD_PROBE_TAG} current_exe={:?} current_dir={:?} exit_code={} error_code={:?} stdout={:?} stderr={:?}",
        std::env::current_exe(),
        std::env::current_dir(),
        res.exit_code,
        res.error_code,
        res.stdout.trim(),
        res.stderr
    );
}

#[tokio::test]
async fn windows_mxc_enforces_sandbox_or_fails_closed_when_psec_absent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = canonicalize_sync(tmp.path());
    let ws = root.join("ws");
    let outside = root.join("outside");
    let creds = root.join("creds");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(ws.join(".cowork")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(ws.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(ws.join(".cowork").join("config.json"), "{}\n").unwrap();
    std::fs::write(creds.join("secret.txt"), "top-secret-token\n").unwrap();

    let env = host_env_with_secret();
    let caps = SandboxManager::new().detect_capabilities(Some("win32"), Some(&env));
    eprintln!(
        "[windows_mxc_live] backend={:?} enforcement={:?} deny_paths={} loopback_ingress={} warning={:?}",
        caps.backend,
        caps.enforcement,
        caps.windows_supports_deny_paths,
        caps.windows_supports_ingress_host_loopback_allow,
        caps.warning
    );

    report_host(&ws, &env);

    let ww_no_net = SandboxPolicy::WorkspaceWrite {
        writable_roots: vec![ws.clone()],
        writable_root_kinds: HashMap::new(),
        network: false,
    };

    if caps.backend != SandboxType::Windows {
        // Host lacks PSEC ProcessContainer support: require_backend and hard floors MUST fail closed.
        let res = run_req(new_req(
            "Write-Output 'should-not-run'",
            ww_no_net,
            &ws,
            &env,
        ))
        .await;
        assert_eq!(
            res.error_code,
            Some(SandboxErrorCode::SandboxRequired),
            "{res:?}"
        );
        assert_eq!(res.sandbox, SandboxType::None);
        assert!(!res.unsandboxed);

        let mut ro_yolo = new_req(
            "Write-Output 'should-not-run'",
            SandboxPolicy::ReadOnly { network: false },
            &ws,
            &env,
        );
        ro_yolo.yolo = true;
        ro_yolo.require_backend = false;
        let ro_res = run_req(ro_yolo).await;
        assert_eq!(
            ro_res.error_code,
            Some(SandboxErrorCode::SandboxRequired),
            "{ro_res:?}"
        );
        return;
    }

    // 1. Workspace write succeeds, COWORK_SANDBOX markers are set, and secrets are stripped.
    let ok = run_req(new_req(
        "if ($env:OPENAI_API_KEY) { exit 99 }; Set-Content -Path 'allowed.txt' -Value 'ok'; Write-Output \"$($env:COWORK_SANDBOX)|$($env:COWORK_SANDBOX_NETWORK_DISABLED)\"",
        ww_no_net.clone(),
        &ws,
        &env,
    ))
    .await;
    if ok.exit_code != 0 {
        probe_first_launch_failure(&ok, &ww_no_net, &ws, &env).await;
    }
    assert_eq!(ok.exit_code, 0, "{ok:?}");
    assert_eq!(ok.sandbox, SandboxType::Windows);
    assert!(!ok.unsandboxed);
    assert_eq!(ok.stdout.trim(), "windows-sandbox|1");
    assert_eq!(
        std::fs::read_to_string(ws.join("allowed.txt"))
            .unwrap()
            .trim(),
        "ok"
    );

    // 2. Write outside workspace is denied by PSEC.
    let escaped = outside.join("escape.txt");
    let outside_res = run_req(new_req(
        &format!(
            "Set-Content -Path '{}' -Value 'nope'",
            escaped.to_string_lossy().replace('\'', "''")
        ),
        ww_no_net.clone(),
        &ws,
        &env,
    ))
    .await;
    assert_ne!(
        outside_res.exit_code, 0,
        "outside write must fail: {outside_res:?}"
    );
    assert!(!escaped.exists(), "outside file must not be created");

    // 3. Protected `.git` and `.cowork` remain readable, while writes into them are denied.
    let git_read = run_req(new_req(
        "Get-Content -Path '.git\\HEAD'",
        ww_no_net.clone(),
        &ws,
        &env,
    ))
    .await;
    assert_eq!(git_read.exit_code, 0, "{git_read:?}");
    assert!(git_read.stdout.contains("refs/heads/main"));

    let git_write = run_req(new_req(
        "Set-Content -Path '.git\\pwned' -Value 'bad'",
        ww_no_net.clone(),
        &ws,
        &env,
    ))
    .await;
    assert_ne!(
        git_write.exit_code, 0,
        ".git write must fail: {git_write:?}"
    );
    assert!(!ws.join(".git").join("pwned").exists());

    let cowork_write = run_req(new_req(
        "Set-Content -Path '.cowork\\pwned' -Value 'bad'",
        ww_no_net.clone(),
        &ws,
        &env,
    ))
    .await;
    assert_ne!(
        cowork_write.exit_code, 0,
        ".cowork write must fail: {cowork_write:?}"
    );
    assert!(!ws.join(".cowork").join("pwned").exists());

    // 4. `read-only` mode denies workspace writes.
    let ro_res = run_req(new_req(
        "Set-Content -Path 'ro-fail.txt' -Value 'nope'",
        SandboxPolicy::ReadOnly { network: false },
        &ws,
        &env,
    ))
    .await;
    assert_ne!(ro_res.exit_code, 0, "read-only write must fail: {ro_res:?}");
    assert!(!ws.join("ro-fail.txt").exists());

    // 5. Credential `read_denied_roots` cannot be read.
    let mut deny_req = new_req(
        &format!(
            "Get-Content -Path '{}'",
            creds
                .join("secret.txt")
                .to_string_lossy()
                .replace('\'', "''")
        ),
        ww_no_net,
        &ws,
        &env,
    );
    deny_req.read_denied_roots = vec![creds.clone()];
    let deny_res = run_req(deny_req).await;
    assert_ne!(
        deny_res.exit_code, 0,
        "denied credential read must fail: {deny_res:?}"
    );
    assert!(!deny_res.stdout.contains("top-secret-token"));

    // 6. Nonexistent writable subdirs, missing `.git`/`.cowork`, and missing credential roots
    //    (including missing intermediate parents) must not cause `CreateProcessSecurityEnvironment`
    //    to fail with `ERROR_PATH_NOT_FOUND` (`0x80070003`), while missing `.git`/`.cowork`
    //    carveouts under existing writable roots remain write-protected and cleaned up on exit.
    let empty_ws = root.join("empty_ws");
    std::fs::create_dir_all(&empty_ws).unwrap();
    let empty_ws_policy = SandboxPolicy::WorkspaceWrite {
        writable_roots: vec![
            empty_ws.clone(),
            empty_ws.join("output"),
            empty_ws.join("uploads"),
        ],
        writable_root_kinds: HashMap::new(),
        network: false,
    };
    let mut missing_paths_req = new_req(
        "Set-Content -Path 'created.txt' -Value 'ok'; Write-Output 'missing-paths-ok'",
        empty_ws_policy.clone(),
        &empty_ws,
        &env,
    );
    missing_paths_req.read_denied_roots = vec![
        root.join("missing-home").join(".cowork").join("auth"),
        empty_ws.join(".cowork").join("auth"),
        root.join("missing-ssh"),
        creds.clone(),
    ];
    let missing_paths_res = run_req(missing_paths_req).await;
    assert_eq!(missing_paths_res.exit_code, 0, "{missing_paths_res:?}");
    assert_eq!(missing_paths_res.stdout.trim(), "missing-paths-ok");
    assert_eq!(
        std::fs::read_to_string(empty_ws.join("created.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    assert!(
        !empty_ws.join(".cowork").exists(),
        "empty placeholder .cowork must be cleaned up after exit"
    );
    assert!(
        !empty_ws.join(".git").exists(),
        "empty placeholder .git must be cleaned up after exit"
    );

    let missing_cowork_write = run_req(new_req(
        "New-Item -ItemType Directory -Force -Path '.cowork' | Out-Null; Set-Content -Path '.cowork\\mcp-servers.json' -Value '{}'",
        empty_ws_policy.clone(),
        &empty_ws,
        &env,
    ))
    .await;
    assert_ne!(
        missing_cowork_write.exit_code, 0,
        "creating .cowork\\mcp-servers.json in a fresh workspace must fail: {missing_cowork_write:?}"
    );
    assert!(
        !empty_ws.join(".cowork").join("mcp-servers.json").exists(),
        ".cowork\\mcp-servers.json must not be created"
    );
    assert!(!empty_ws.join(".cowork").exists());

    let missing_git_write = run_req(new_req(
        "New-Item -ItemType Directory -Force -Path '.git\\hooks' | Out-Null; Set-Content -Path '.git\\hooks\\pre-commit' -Value 'echo pwned'",
        empty_ws_policy,
        &empty_ws,
        &env,
    ))
    .await;
    assert_ne!(
        missing_git_write.exit_code, 0,
        "creating .git\\hooks\\pre-commit in a fresh workspace must fail: {missing_git_write:?}"
    );
    assert!(
        !empty_ws
            .join(".git")
            .join("hooks")
            .join("pre-commit")
            .exists(),
        ".git\\hooks\\pre-commit must not be created"
    );
    assert!(!empty_ws.join(".git").exists());
}
