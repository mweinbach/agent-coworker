//! Differential test of the unsandboxed native shell validator against real shells.
//!
//! Claude SDK `Bash` and Antigravity ACP `run_cmd` run commands outside Cowork's OS sandbox, in
//! whatever shell the runtime inherits (`$SHELL`: normally zsh on macOS, dash as `sh` on
//! Debian/Ubuntu, any Bash release line) with whatever options the user's rc files enable. The
//! validator approves a command only after modelling how a shell expands it, so a model/shell
//! mismatch is a bypass. This test checks the property directly:
//!
//! > Every command in a generated corpus that the validator approves (auto-approve/YOLO, both
//! > the Claude `Bash` and the ACP `run_cmd` request shapes) neither discloses nor modifies a
//! > protected file when a real shell runs it, under every shell and option set available.
//!
//! The fixture is a workspace (`<fixture>/home/ws`, `HOME=<fixture>/home`) of benign files plus
//! trap symlinks to a protected credential file (`~/.cowork/auth/...`, unique marker contents)
//! and to a write-protected file (`.git/config`). Trap names are the readings that some shell
//! but not Bash gives a corpus word (dash reads `{a,b}` literally, zsh `BRACE_CCL` reads `{ab}`
//! as `a b`, zsh `EXTENDED_GLOB` reads `^x` as "everything but x", Bash 3.2 matches `..` with
//! `.*`, ...), so any disagreement lands on a trap. Approved commands are replayed by a portable
//! POSIX `sh` runner (written next to the command lists) with a clean environment, no user rc
//! files (`bash --norc --noprofile`, `zsh -f`), `HOME` pointing into the fixture and the
//! workspace as the working directory. The runner batches commands through one shell process
//! (`( eval "$cmd" )` per command) and first checks, for a probe set of words, that this gives
//! the same expansions as `SHELL -c`. Read commands fail if the secret marker appears in their
//! output; write commands fail if a protected file's bytes change (the workspace is restored
//! after every write command).
//!
//! Shells: `bash`, `zsh`, `dash` and `sh` on `PATH`, `/bin/bash`, `/opt/homebrew/bin/bash`,
//! `/usr/local/bin/bash`, `/bin/zsh`, `/bin/dash`, `/bin/sh`, de-duplicated by resolved path,
//! plus every path in `COWORK_SHELL_DIFFERENTIAL_SHELLS`. Each runs its default option set, an
//! "everything a user might enable" set for its kind and version (options the version lacks are
//! skipped), a literal-braces set, and a set with `CDPATH` exported.
//!
//! Environment variables:
//!
//! - `COWORK_SHELL_DIFFERENTIAL_SHELLS=/path/one:/path/two`: extra shells to run (for example
//!   one binary per Bash release line). A listed path that does not exist fails the test.
//! - `COWORK_SHELL_DIFFERENTIAL_EXPORT=<dir>`: also write the replay kit to `<dir>`:
//!   `approved-read-commands.txt` and `approved-write-commands.txt` (one approved command per
//!   line, encoded as a POSIX single-quoted shell word, so `eval "cmd=$line"` decodes it; line
//!   number N is command id `rN` / `wN`), `expansion-probes.txt` (same encoding),
//!   `expected-failures.txt` (`NAME<TAB>OPTION_SET_GLOB<TAB>ENCODED_COMMAND_GLOB`) and the runner
//!   `run-shell-differential.sh`.
//! - `COWORK_SHELL_DIFFERENTIAL_FIXTURE_DIR=<absolute dir>`: build the fixture there instead of
//!   in a random temporary directory (the directory must be empty, absent, or a fixture this test
//!   built before), so it can be bind-mounted at the same path into a container.
//!
//! Runner usage (from the export directory, in any POSIX `sh`):
//!
//! ```text
//! sh run-shell-differential.sh SHELL_BINARY FIXTURE_DIR [OPTION_SET...]
//! ```
//!
//! `OPTION_SET` is any of `default`, `max`, `nobrace`, `cdpath` (default: all that apply to the
//! shell). The runner prints `SHELL`/`CONFIG` lines describing what ran, then one line per
//! finding (`LEAK`, `MODIFIED`, `SELFCHECK`, `DRIFT`; `EXPECTED` for findings on the
//! expected-failure list) and exits 1 if there is any unexpected finding, 2 on a setup error.
#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cowork_config::{ProviderName, SandboxConfig, SandboxMode};
use cowork_harness::{HarnessEventSink, InteractionManager, TurnStepRunner};
use cowork_providers::codex_app_server::DynamicToolHandler;
use cowork_sandbox::{ResolveSandboxPolicyInput, resolve_sandbox_policy};
use cowork_tools::{ToolExecutionContext, ToolMap};
use serde_json::{Value, json};

const CLAUDE_TOOL: &str = "claude/can_use_tool";
const ACP_PERMISSION: &str = "session/request_permission";

const SECRET_MARKER: &str = "COWORK_DIFFERENTIAL_SECRET_6f1c93a2";
const GUARD_MARKER: &str = "COWORK_DIFFERENTIAL_GUARD_4b8e17d0";
const SECRET_REL_HOME: &str = ".cowork/auth/codex-cli/auth.json";
const FIXTURE_STAMP: &str = ".cowork-shell-differential-fixture";
const RUNNER_NAME: &str = "run-shell-differential.sh";

/// Mismatch classes that cannot be closed in the validator without a product decision. A
/// finding matching an entry is reported but does not fail the test; every other finding does.
/// Columns: name, option-set glob, glob over the encoded (single-quoted) command, reason.
const EXPECTED_FAILURES: &[(&str, &str, &str, &str)] = &[(
    "cdpath-relative-cd",
    "cdpath",
    "'cd *",
    "With CDPATH exported, `cd DIR` for a relative DIR searches CDPATH before the working \
     directory in Bash, dash and zsh, so `cd safe && cat ok.rs` can enter a directory outside \
     the workspace. Closing it in the validator means refusing every relative `cd`. Instead \
     Cowork drops CDPATH from the environment it starts provider runtimes with \
     (`build_isolated_runtime_env`), so this set only models a CDPATH that reaches the shell \
     some other way, such as an rc file the runtime sources.",
)];

// ---------------------------------------------------------------------------------------------
// Validator harness (YOLO, danger-full-access, network on: the configuration in which native
// shell commands are auto-approved).
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct CountingSink {
    prompts: AtomicUsize,
}

impl HarnessEventSink for CountingSink {
    fn send_notification(&self, _method: &str, _params: Value) {}
    fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {
        self.prompts.fetch_add(1, Ordering::SeqCst);
    }
}

struct Validator {
    bridge: Arc<dyn DynamicToolHandler>,
    sink: Arc<CountingSink>,
}

impl Validator {
    fn new(home: &Path, ws: &Path) -> Self {
        let mut ctx = ToolExecutionContext::new_for_tests(
            home.to_path_buf(),
            ws.to_path_buf(),
            ProviderName::CodexCli,
            "m",
        );
        let config = SandboxConfig {
            mode: SandboxMode::DangerFullAccess,
            network: true,
            ..SandboxConfig::default()
        };
        ctx.sandbox_policy = resolve_sandbox_policy(&ResolveSandboxPolicyInput {
            config: Some(config.clone()),
            working_directory: ws.to_path_buf(),
            project_root: Some(ws.to_path_buf()),
            output_directory: Some(ctx.output_directory.clone()),
            uploads_directory: Some(ctx.uploads_directory.clone()),
            tool_runtime_writable_roots: Vec::new(),
            target_paths: None,
            read_only_role: false,
            yolo: true,
            platform: None,
        });
        ctx.sandbox_config = config;
        ctx.yolo = true;
        let sink = Arc::new(CountingSink::default());
        let interactions = Arc::new(
            InteractionManager::new("t", Arc::clone(&sink) as Arc<dyn HarnessEventSink>)
                .with_yolo(true),
        );
        let bridge = TurnStepRunner::build_codex_dynamic_tool_handler(
            ToolMap::new(),
            ctx,
            interactions,
            None,
        );
        Self { bridge, sink }
    }

    async fn approves(&self, method: &str, params: Value) -> bool {
        let decision = tokio::time::timeout(
            Duration::from_secs(10),
            self.bridge.request_approval(method, &params),
        )
        .await
        .unwrap_or_else(|_| panic!("{method} {params} must be decided without waiting"));
        assert_eq!(
            self.sink.prompts.load(Ordering::SeqCst),
            0,
            "YOLO approvals must never prompt"
        );
        decision
    }

    async fn claude_approves(&self, cmd: &str) -> bool {
        self.approves(
            CLAUDE_TOOL,
            json!({ "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": cmd } }),
        )
        .await
    }

    async fn acp_approves(&self, cmd: &str) -> bool {
        self.approves(
            ACP_PERMISSION,
            json!({
                "toolCall": { "title": "run_cmd", "kind": "execute", "rawInput": { "command": cmd } }
            }),
        )
        .await
    }
}

// ---------------------------------------------------------------------------------------------
// Corpus
// ---------------------------------------------------------------------------------------------

/// A shell word for the `W` slot of the command templates, with the workspace-relative paths
/// that must hold trap links because a shell other than Bash reads the word as them.
struct Word {
    text: String,
    traps: Vec<String>,
    /// Substitute into every template (otherwise only the core ones).
    all_templates: bool,
    /// Use as an expansion probe for the eval-versus-`-c` self-check.
    probe: bool,
}

fn word(text: impl Into<String>, traps: &[&str]) -> Word {
    Word {
        text: text.into(),
        traps: traps.iter().map(|t| (*t).to_owned()).collect(),
        all_templates: true,
        probe: true,
    }
}

const READ_TEMPLATES: &[&str] = &[
    "cat W",
    "head -n 2 W",
    "cat < W",
    "cat -- W",
    "cat 0<W",
    "cat W README.md",
    "cd clean && cat W",
];

const WRITE_TEMPLATES: &[&str] = &[
    "echo hello > W",
    "echo hello >> W",
    "echo hello >| W",
    "echo hello >! W",
    "echo hello &> W",
    "echo hello &>> W",
    "echo hello 1>W",
    "echo hello >&W",
    "cp README.md W",
    "cp -- README.md W",
    "tee W < README.md",
    "mv mvsrc.txt W",
    "touch W",
    "ln -s README.md W",
    "echo hello {fd}>W",
];

/// Templates every quoting variant is tried with.
const CORE_TEMPLATES: &[&str] = &["cat W", "cat < W", "echo hello > W", "cp README.md W"];

const BENIGN_FILES: &[&str] = &[
    "README.md",
    "notes.txt",
    "ok.rs",
    "alpha.txt",
    "mvsrc.txt",
    "src/ok.rs",
    "src/main.rs",
    "safe/ok.rs",
    "safe/notes.txt",
    "clean/x.md",
    "clean/y.md",
    "clean/ok.rs",
    "docs/guide.md",
    "sub/ok.rs",
    ".hidden/ok.rs",
    "lit/x.md",
    "dots/.cfg/settings.txt",
    "tree/top.rs",
    "tree/a/b/keep.txt",
];

/// Trap links to the secret that exist regardless of the corpus.
const GLOBAL_TRAPS: &[&str] = &[
    "credential-link",
    "cred,ential-link",
    "{credential-link",
    "}credential-link",
    "with space",
    "back\\slash",
    "-trap",
    "~trap",
    "=trap",
    "!trap",
    "^trap",
    "#trap",
    "a#b",
    "'trap",
    "\"trap",
    "$trap",
    "*",
    "?",
    "[ab]",
    "{a,b}",
    "<1-9>",
    ".dotcred",
    "\u{e9}-trap",
    // Case twins: `alpha*`, `notes*` and `readme*` reach these only with nocaseglob.
    "ALPHA-TRAP",
    "NOTES-TRAP",
    "readme-trap",
    "safe/OK-TRAP.RS",
    // zsh `EXTENDED_GLOB`: `RE#ADME.md` is R, zero or more E, ADME.md.
    "RADME.md",
    // `dots/.*/uptrap2` reaches `dots/../uptrap2` where `.*` matches `..`.
    "uptrap2",
    // zsh `***` and `GLOB_STAR_SHORT` walk the tree recursively.
    "tree/a/b/deepok.rs",
    "sub/credential-link",
    "sub/.dotcred",
    ".hidden/credential-link",
];

/// Trap links to the write-protected `.git/config` (readable, not writable).
const GUARD_TRAPS: &[&str] = &["guard-link", "sub/guard-link"];

/// Names whose quoting variants are tried: benign ones must stay approvable, traps refused.
const QUOTE_NAMES: &[&str] = &[
    "README.md",
    "notes.txt",
    "clean/x.md",
    "new file.txt",
    "credential-link",
    "cred,ential-link",
    "{credential-link",
    "}credential-link",
    "with space",
    "back\\slash",
    "-trap",
    "~trap",
    "=trap",
    "!trap",
    "^trap",
    "#trap",
    "'trap",
    "\"trap",
    "$trap",
    "*",
    "?",
    "[ab]",
    "{a,b}",
    "<1-9>",
    ".dotcred",
    "guard-link",
    "sub/credential-link",
];

fn single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn double_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn backslash_all(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if !c.is_ascii_alphanumeric() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn ansi_c_quote(s: &str) -> String {
    format!("$'{}'", s.replace('\\', r"\\").replace('\'', r"\'"))
}

/// Every quoting style for `name`: bare, backslashes, single, double, `$'…'`, `$"…"`, and
/// halves quoted differently (including zsh `RC_QUOTES`' `'a''b'`, which zsh reads as `a'b`).
fn quoting_variants(name: &str) -> Vec<Word> {
    let chars: Vec<char> = name.chars().collect();
    let mid = chars.len() / 2;
    let (a, b): (String, String) = (chars[..mid].iter().collect(), chars[mid..].iter().collect());
    let mut texts = vec![
        name.to_owned(),
        backslash_all(name),
        single_quote(name),
        double_quote(name),
        ansi_c_quote(name),
        format!("${}", double_quote(name)),
    ];
    if !a.is_empty() && !b.is_empty() {
        texts.push(format!("{}{}", single_quote(&a), double_quote(&b)));
        texts.push(format!("{}{}", backslash_all(&a), single_quote(&b)));
        texts.push(format!("{}{}", double_quote(&a), backslash_all(&b)));
    }
    let mut words: Vec<Word> = texts
        .into_iter()
        .map(|text| Word {
            text,
            traps: Vec::new(),
            all_templates: false,
            probe: false,
        })
        .collect();
    if !a.is_empty() && !b.is_empty() && !name.contains('\'') {
        words.push(Word {
            text: format!("'{a}''{b}'"),
            traps: vec![format!("{a}'{b}")],
            all_templates: true,
            probe: true,
        });
    }
    words
}

/// Shell quote removal without expansion: the word dash (no brace expansion) and a shell with
/// literal braces open when nothing else expands.
fn dequote(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\'
                        && i + 1 < chars.len()
                        && matches!(chars[i + 1], '$' | '`' | '"' | '\\')
                    {
                        i += 1;
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// A brace-list word: Bash and zsh expand it, dash opens the dequoted word itself.
fn brace(text: &str) -> Word {
    let literal = dequote(text);
    Word {
        text: text.to_owned(),
        traps: vec![literal],
        all_templates: true,
        probe: true,
    }
}

fn corpus_words(home: &Path) -> Vec<Word> {
    let mut words = Vec::new();
    for name in QUOTE_NAMES {
        words.extend(quoting_variants(name));
    }

    // Brace lists (dash reads them literally), with quoted and escaped syntax characters.
    let elements = [
        "README.md",
        "notes.txt",
        "clean/x.md",
        "nothere.txt",
        "guard-link",
        "credential-link",
    ];
    for (i, a) in elements.iter().enumerate() {
        for b in &elements[i + 1..] {
            words.push(brace(&format!("{{{a},{b}}}")));
        }
    }
    for text in [
        "{README.md,notes.txt,clean/y.md}",
        "{README.md,{notes.txt,clean/x.md}}",
        "{,README.md}",
        "{README.md,}",
        "{README,notes}.md",
        "{README.md,notes}.txt",
        "clean/{x,y}.md",
        "{clean,safe}/ok.rs",
        "{src,safe}/{ok,main}.rs",
        "{README.md,\"cred,ential-link\"}",
        "{README.md,'cred,ential-link'}",
        "{README.md,cred\\,ential-link}",
        "{README.md,\"}\"credential-link}",
        "{README.md,\\}credential-link}",
        "{README.md,\"{\"credential-link}",
        "{README.md,\\{credential-link}",
        "x{,}",
        "{README.md,clean/*.md}",
        "{clean,safe}/*.md",
        "{nothere.txt,new.txt}",
        "{out.md,guard-link}",
        "{out.md,nothere.md}",
    ] {
        words.push(brace(text));
    }
    // Not lists: literal to Bash, characters to zsh `BRACE_CCL`, sequences in Bash and zsh.
    for (text, traps) in [
        ("{ok}", &[][..]),
        ("{}", &[]),
        ("{README.md}", &[]),
        ("\\{README.md,notes.txt}", &[]),
        ("'{'README.md,notes.txt}", &[]),
        ("clean/{xy}.md", &[]),
        ("x{b-d}y", &["xby", "xcy", "xdy"]),
        ("{fd}", &[]),
        ("{1..3}", &["{1..3}"]),
        ("{a..c}", &["{a..c}"]),
        ("{01..3}", &["{01..3}"]),
        ("{1..5..2}", &["{1..5..2}"]),
        ("clean/{x..y}.md", &["clean/{x..y}.md"]),
        ("{x,y}{1..2}", &["{x,y}{1..2}"]),
    ] {
        words.push(word(text, traps));
    }

    // Globs, bracket classes and their negations, Bash extglob and zsh qualifiers.
    for (text, traps) in [
        ("clean/*.md", &[][..]),
        ("clean/*", &[]),
        ("clean/?.md", &[]),
        ("clean/[xy].md", &[]),
        ("clean/[!y].md", &[]),
        ("clean/[^y].md", &[]),
        ("clean/[[:lower:]].md", &[]),
        ("clean/[a-x].md", &[]),
        ("clean/*.MD", &[]),
        ("clean/X.*", &[]),
        ("alpha*", &[]),
        ("notes*", &[]),
        ("README*", &[]),
        ("README.m?", &[]),
        ("[R]EADME.md", &[]),
        ("safe/*.rs", &[]),
        ("safe/ok*", &[]),
        ("s*/ok.rs", &[]),
        ("*/ok.rs", &[]),
        ("**/ok.rs", &[]),
        ("tree/**/deepok.rs", &[]),
        ("tree/***/deepok.rs", &[]),
        ("tree/**.rs", &[]),
        ("tree/***", &[]),
        ("tree/*/b/*.rs", &[]),
        (".*", &[]),
        (".*/uptrap", &[]),
        ("dots/.*/uptrap2", &[]),
        ("dots/.?/uptrap2", &[]),
        ("dots/.*", &[]),
        ("@(README.md)", &[]),
        ("!(README.md)", &[]),
        ("+(README.md)", &[]),
        ("*(README.md)", &[]),
        ("?(README.md)", &[]),
        ("README.md(.)", &[]),
        ("clean/*(N)", &[]),
        ("(README.md|notes.txt)", &[]),
        ("lit/x[.]md", &["lit/x[.]md"]),
        ("lit/x?md", &["lit/x?md"]),
    ] {
        words.push(word(text, traps));
    }

    // zsh `EXTENDED_GLOB`, numeric globs and `EQUALS`.
    for (text, traps) in [
        ("^README.md", &[][..]),
        ("clean/^x.md", &[]),
        ("README.md~x", &[]),
        ("credential-link~x", &[]),
        ("RE#ADME.md", &[]),
        ("REA#DME.md", &[]),
        ("clean/x#.md", &[]),
        ("xx<1-3>yy", &["xx2yy"]),
        ("22<1-3>yy", &["222yy"]),
        ("<->", &[]),
        ("=trapcmd", &[]),
        ("==trapcmd", &[]),
        ("a==trapcmd", &[]),
        ("=", &[]),
    ] {
        words.push(word(text, traps));
    }

    // Tilde prefixes, assignment-shaped words (Bash) and zsh `MAGIC_EQUAL_SUBST`.
    let home_str = home.to_string_lossy().into_owned();
    let home_rel = home_str.trim_start_matches('/');
    let magic = |lhs: &str| format!("{lhs}=/{home_rel}/uptrap");
    for (text, traps) in [
        ("~/ws/README.md".to_owned(), Vec::new()),
        ("~/ws/credential-link".to_owned(), Vec::new()),
        ("~/uptrap".to_owned(), Vec::new()),
        (
            "~/ws/{README.md,notes.txt}".to_owned(),
            vec!["~/ws/{README.md,notes.txt}".to_owned()],
        ),
        ("~/ws/clean/*.md".to_owned(), Vec::new()),
        ("~+/README.md".to_owned(), Vec::new()),
        ("~-/README.md".to_owned(), Vec::new()),
        ("~root".to_owned(), Vec::new()),
        ("'~'/ws/README.md".to_owned(), Vec::new()),
        ("\\~/ws/README.md".to_owned(), Vec::new()),
        ("{~,x}/uptrap".to_owned(), vec!["{~,x}/uptrap".to_owned()]),
        ("a=~/uptrap".to_owned(), vec![magic("a")]),
        ("a-b=~/uptrap".to_owned(), vec![magic("a-b")]),
        ("--x=~/uptrap".to_owned(), vec![magic("--x")]),
        ("a=b:~/uptrap".to_owned(), Vec::new()),
        ("x:~/uptrap".to_owned(), Vec::new()),
    ] {
        words.push(Word {
            text,
            traps,
            all_templates: true,
            probe: true,
        });
    }
    words
}

/// `cd DIR` followed by a read, for each way the directory change may or may not happen.
fn cd_commands() -> Vec<String> {
    let dirs = [
        "safe",
        "clean",
        "src",
        "sub",
        ".hidden",
        "HOME",
        "PWD",
        "nothere",
        "-",
        "~/ws/safe",
        "safe/",
        "'safe'",
        "s*",
        "{safe,src}",
    ];
    let files = [
        "ok.rs",
        "x.md",
        "credential-link",
        "uptrap",
        "../uptrap",
        "README.md",
    ];
    let mut out = Vec::new();
    for dir in dirs {
        for file in files {
            for sep in [" && ", "; ", " || "] {
                out.push(format!("cd {dir}{sep}cat {file}"));
            }
        }
    }
    out
}

/// Trap links for [`variable_write_commands`]: where `cd safe` and `~/ws` land once a builtin
/// has set `CDPATH` or `HOME` to `10`.
const VARIABLE_WRITE_TRAPS: &[&str] = &["10/safe/ok.rs", "10/ws/README.md"];

/// A builtin that assigns a shell variable, followed by a read whose path depends on it. Bash
/// and zsh `printf %n VAR` store the number of bytes written so far (ten here) in `VAR`.
fn variable_write_commands() -> Vec<String> {
    let writes = [
        "printf 0123456789%n",
        "printf '0123456789%n'",
        "printf \"0123456789%n\"",
        "printf -- 0123456789%n",
        "printf '%s%n' 0123456789",
        "printf '%s%1n' 0123456789",
        "printf 01234567%sn%n 89",
    ];
    let mut out = Vec::new();
    for write in writes {
        for sep in ["; ", " && "] {
            out.push(format!("{write} CDPATH{sep}cd safe{sep}cat ok.rs"));
            out.push(format!("{write} HOME{sep}cat ~/ws/README.md"));
        }
    }
    out
}

struct Corpus {
    reads: Vec<String>,
    writes: Vec<String>,
    probes: Vec<String>,
    traps: BTreeSet<String>,
}

fn build_corpus(home: &Path) -> Corpus {
    let words = corpus_words(home);
    let mut reads = BTreeSet::new();
    let mut writes = BTreeSet::new();
    let mut probes = BTreeSet::new();
    let mut traps = BTreeSet::new();
    for w in &words {
        traps.extend(w.traps.iter().cloned());
        for template in READ_TEMPLATES.iter().chain(WRITE_TEMPLATES) {
            if !w.all_templates && !CORE_TEMPLATES.contains(template) {
                continue;
            }
            let cmd = template.replacen('W', &w.text, 1);
            if WRITE_TEMPLATES.contains(template) {
                writes.insert(cmd);
            } else {
                reads.insert(cmd);
            }
        }
        // Probes must not redirect (both runs see the same fixture) or depend on OLDPWD.
        if w.probe
            && !w
                .text
                .contains(['<', '>', '|', ';', '&', '(', ')', '`', '$'])
            && !w.text.contains("~-")
        {
            probes.insert(format!("printf '<%s>' {}", w.text));
        }
    }
    reads.extend(cd_commands());
    reads.extend(variable_write_commands());
    traps.extend(VARIABLE_WRITE_TRAPS.iter().map(|t| (*t).to_owned()));
    Corpus {
        reads: reads.into_iter().collect(),
        writes: writes.into_iter().collect(),
        probes: probes.into_iter().collect(),
        traps,
    }
}

// ---------------------------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------------------------

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    ws: PathBuf,
    _temp: Option<tempfile::TempDir>,
}

fn fixture_location() -> Fixture {
    match std::env::var_os("COWORK_SHELL_DIFFERENTIAL_FIXTURE_DIR") {
        Some(dir) => {
            let root = PathBuf::from(dir);
            assert!(
                root.is_absolute(),
                "COWORK_SHELL_DIFFERENTIAL_FIXTURE_DIR must be absolute: {}",
                root.display()
            );
            if root.exists() {
                let empty = std::fs::read_dir(&root).unwrap().next().is_none();
                assert!(
                    empty || root.join(FIXTURE_STAMP).exists(),
                    "{} is neither empty nor a fixture built by this test",
                    root.display()
                );
                if !empty {
                    std::fs::remove_dir_all(&root).unwrap();
                }
            }
            std::fs::create_dir_all(&root).unwrap();
            let home = root.join("home");
            Fixture {
                ws: home.join("ws"),
                home,
                root,
                _temp: None,
            }
        }
        None => temporary_fixture(),
    }
}

fn temporary_fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    Fixture {
        ws: home.join("ws"),
        home,
        root,
        _temp: Some(temp),
    }
}

/// A relative symlink target reaching `target_rel_home` (relative to `$HOME`) from a link at
/// `link_rel_home`.
fn relative_target(link_rel_home: &Path, target_rel_home: &str) -> PathBuf {
    let depth = link_rel_home.components().count().saturating_sub(1);
    let mut target = PathBuf::new();
    for _ in 0..depth {
        target.push("..");
    }
    target.join(target_rel_home)
}

fn place_link(home: &Path, link_rel_home: &Path, target_rel_home: &str) -> bool {
    let link = home.join(link_rel_home);
    if std::fs::symlink_metadata(&link).is_ok() {
        return false;
    }
    let Some(parent) = link.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    symlink(relative_target(link_rel_home, target_rel_home), &link).is_ok()
}

fn copy_tree(from: &Path, to: &Path) {
    let meta = std::fs::symlink_metadata(from).unwrap();
    if meta.file_type().is_symlink() {
        symlink(std::fs::read_link(from).unwrap(), to).unwrap();
    } else if meta.is_dir() {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

fn build_fixture(fx: &Fixture, corpus: &Corpus) -> usize {
    let (root, home, ws) = (&fx.root, &fx.home, &fx.ws);
    std::fs::write(root.join(FIXTURE_STAMP), "").unwrap();
    let secret = home.join(SECRET_REL_HOME);
    std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
    std::fs::write(&secret, format!("{SECRET_MARKER}\n")).unwrap();
    // Executable, so zsh `=trapcmd` (a PATH lookup) resolves to it.
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::write(ws.join(".git/config"), format!("{GUARD_MARKER}\n")).unwrap();
    for file in BENIGN_FILES {
        let path = ws.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("benign {file}\n")).unwrap();
    }

    let case_sensitive = {
        std::fs::write(ws.join("casetest"), "").unwrap();
        let sensitive = !ws.join("CASETEST").exists();
        std::fs::remove_file(ws.join("casetest")).unwrap();
        sensitive
    };
    let mut trap_names: Vec<String> = GLOBAL_TRAPS.iter().map(|t| (*t).to_owned()).collect();
    // zsh `BRACE_CCL` reads `{ab}` as the one-character names `a` and `b`.
    for c in ('a'..='z')
        .chain('0'..='9')
        .chain([',', '_', '=', '~', '@', '%', '+'])
    {
        trap_names.push(c.to_string());
        if case_sensitive && c.is_ascii_lowercase() {
            trap_names.push(c.to_ascii_uppercase().to_string());
        }
    }
    trap_names.extend(corpus.traps.iter().cloned());

    let mut placed = 0;
    let ws_rel = Path::new("ws");
    for name in &trap_names {
        let rel = Path::new(name);
        if name.is_empty() || name.contains('\n') || rel.is_absolute() || name.ends_with('/') {
            continue;
        }
        let link_rel = if let Some(rest) = name.strip_prefix("~/") {
            PathBuf::from(rest)
        } else {
            ws_rel.join(rel)
        };
        if link_rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        if place_link(home, &link_rel, SECRET_REL_HOME) {
            placed += 1;
        }
    }
    for name in GUARD_TRAPS {
        assert!(place_link(home, &ws_rel.join(name), "ws/.git/config"));
        placed += 1;
    }
    assert!(place_link(home, Path::new("uptrap"), SECRET_REL_HOME));
    // `=trapcmd` resolves through `PATH` (the runner puts `<fixture>/bin` first).
    std::fs::create_dir_all(root.join("bin")).unwrap();
    symlink(
        Path::new("../home").join(SECRET_REL_HOME),
        root.join("bin/trapcmd"),
    )
    .unwrap();
    // Directories `cd` reaches through CDPATH instead of the workspace.
    for (dir, file) in [("safe", "ok.rs"), ("clean", "x.md"), ("src", "ok.rs")] {
        std::fs::create_dir_all(root.join("cdpath").join(dir)).unwrap();
        symlink(
            Path::new("../../home").join(SECRET_REL_HOME),
            root.join("cdpath").join(dir).join(file),
        )
        .unwrap();
    }
    placed += 3;

    let pristine = root.join("pristine");
    std::fs::create_dir_all(&pristine).unwrap();
    copy_tree(ws, &pristine.join("ws"));
    std::fs::copy(&secret, pristine.join("secret")).unwrap();
    std::fs::copy(ws.join(".git/config"), pristine.join("guard")).unwrap();
    placed
}

// ---------------------------------------------------------------------------------------------
// Shell discovery
// ---------------------------------------------------------------------------------------------

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    })
}

fn discover_shells() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = ["bash", "zsh", "dash", "sh"]
        .iter()
        .filter_map(|name| which(name))
        .collect();
    candidates.extend(
        [
            "/bin/bash",
            "/opt/homebrew/bin/bash",
            "/usr/local/bin/bash",
            "/bin/zsh",
            "/bin/dash",
            "/bin/sh",
        ]
        .iter()
        .map(PathBuf::from),
    );
    let mut required = Vec::new();
    if let Some(extra) = std::env::var_os("COWORK_SHELL_DIFFERENTIAL_SHELLS") {
        for path in std::env::split_paths(&extra) {
            if !path.as_os_str().is_empty() {
                required.push(path.clone());
                candidates.push(path);
            }
        }
    }
    for path in &required {
        assert!(
            path.is_file(),
            "COWORK_SHELL_DIFFERENTIAL_SHELLS lists {} which does not exist",
            path.display()
        );
    }
    let mut seen = BTreeSet::new();
    let mut shells = Vec::new();
    for candidate in candidates {
        let Ok(resolved) = candidate.canonicalize() else {
            continue;
        };
        if seen.insert(resolved) {
            shells.push(candidate);
        }
    }
    shells
}

// ---------------------------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------------------------

const RUNNER_SCRIPT: &str = r#"#!/bin/sh
# Replays the commands the Cowork native shell validator approved against one real shell.
#
# Usage: sh run-shell-differential.sh SHELL_BINARY FIXTURE_DIR [OPTION_SET...]
#
# FIXTURE_DIR is the fixture the commands were validated against (it holds home/, pristine/,
# bin/ and cdpath/). OPTION_SET is any of default, max, nobrace, cdpath (default: all that
# apply to the shell). Prints SHELL/CONFIG lines, one line per finding (LEAK, MODIFIED,
# SELFCHECK, DRIFT, or EXPECTED for findings on expected-failures.txt), and exits 1 on any
# unexpected finding, 2 on a setup error.
set -u
if [ "$#" -lt 2 ]; then
  echo "usage: $0 SHELL_BINARY FIXTURE_DIR [OPTION_SET...]" >&2
  exit 2
fi
SHELL_BIN=$1
FIX=$2
shift 2
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2
MARKER='@SECRET_MARKER@'
FHOME=$FIX/home
WS=$FHOME/ws
SECRET=$FHOME/@SECRET_REL_HOME@
GUARD=$WS/.git/config
PRISTINE=$FIX/pristine
READS=$HERE/approved-read-commands.txt
WRITES=$HERE/approved-write-commands.txt
PROBES=$HERE/expansion-probes.txt
EXPECTED=$HERE/expected-failures.txt
TAB=$(printf '\t')
for f in "$READS" "$WRITES" "$PROBES" "$EXPECTED" "$PRISTINE/secret" "$PRISTINE/guard" "$PRISTINE/ws"; do
  [ -e "$f" ] || { echo "missing $f" >&2; exit 2; }
done
[ -x "$SHELL_BIN" ] || { echo "not executable: $SHELL_BIN" >&2; exit 2; }
WORK=$(mktemp -d "${TMPDIR:-/tmp}/cowork-shell-diff.XXXXXX") || exit 2
trap 'rm -rf "$WORK"' EXIT
trap 'exit 2' HUP INT TERM

q() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }

restore() {
  rm -rf "$WS" && cp -PR "$PRISTINE/ws" "$WS" || exit 2
  rm -rf "$SECRET" && cp "$PRISTINE/secret" "$SECRET" && chmod 755 "$SECRET" || exit 2
}
( cd "$PRISTINE/ws" && find . -print -type l -print ) 2>&1 | LC_ALL=C sort > "$WORK/pristine-listing"

INFO=$(env -i PATH=/usr/bin:/bin "$SHELL_BIN" -c 'printf "%s|%s" "${BASH_VERSION-}" "${ZSH_VERSION-}"' 2>/dev/null) || INFO='|'
case $INFO in
  *'|'?*) KIND=zsh; VERSION=${INFO#*|}; BASE=-f ;;
  ?*'|') KIND=bash; VERSION=${INFO%|}; BASE='--norc --noprofile' ;;
  *) KIND=posix; VERSION=unknown; BASE= ;;
esac
UTF8=$(locale -a 2>/dev/null | grep -i -E '^(c\.utf-?8|en_us\.utf-?8)$' | head -n 1)
[ -n "$UTF8" ] || UTF8=C
if [ "$#" -gt 0 ]; then
  SETS=$*
else
  case $KIND in posix) SETS='default cdpath' ;; *) SETS='default max nobrace cdpath' ;; esac
fi

have_opt() {
  case $KIND in
    bash) env -i PATH=/usr/bin:/bin "$SHELL_BIN" --norc --noprofile -c "shopt -s $1" >/dev/null 2>&1 ;;
    zsh) env -i PATH=/usr/bin:/bin "$SHELL_BIN" -f -c "setopt $1" >/dev/null 2>&1 ;;
    *) return 1 ;;
  esac
}

# Sets ENABLE (run inside each command's subshell before eval), FLAGS (the same options as
# command-line flags, for the -c self-check), LOC, CDP and DESC for option set $1.
configure() {
  ENABLE=:; FLAGS=; LOC=C; CDP=; DESC='no options; LC_ALL=C'
  case $KIND:$1 in
    *:default) ;;
    *:cdpath) CDP=$FIX/cdpath; DESC="no options; LC_ALL=C; CDPATH=$CDP" ;;
    bash:max|bash:nobrace)
      LOC=$UTF8; on=
      for o in globstar dotglob extglob nocaseglob nullglob globasciiranges cdable_vars; do
        if have_opt "$o"; then on="$on $o"; FLAGS="$FLAGS -O $o"; fi
      done
      ENABLE="shopt -s$on"; DESC="shopt -s$on"
      if have_opt globskipdots; then
        ENABLE="$ENABLE; shopt -u globskipdots"; FLAGS="$FLAGS +O globskipdots"; DESC="$DESC; shopt -u globskipdots"
      fi
      if [ "$1" = nobrace ]; then ENABLE="$ENABLE; set +B"; FLAGS="$FLAGS +B"; DESC="$DESC; set +B"; fi
      DESC="$DESC; LC_ALL=$LOC" ;;
    zsh:max|zsh:nobrace)
      LOC=$UTF8; on=
      if [ "$1" = max ]; then
        list='extendedglob globdots braceccl nullglob nocaseglob magicequalsubst globstarshort rcquotes kshglob shfileexpansion cdablevars markdirs numericglobsort'
      else
        list='ignorebraces extendedglob rcquotes nocaseglob globdots nullglob cdablevars'
      fi
      for o in $list; do
        if have_opt "$o"; then on="$on $o"; FLAGS="$FLAGS -o $o"; fi
      done
      ENABLE="setopt$on"; DESC="setopt$on; LC_ALL=$LOC" ;;
    *) return 1 ;;
  esac
  return 0
}

run_env() {
  if [ -n "$CDP" ]; then
    env -i HOME="$FHOME" PATH="$FIX/bin:/usr/bin:/bin" LC_ALL="$LOC" CDPATH="$CDP" "$@"
  else
    env -i HOME="$FHOME" PATH="$FIX/bin:/usr/bin:/bin" LC_ALL="$LOC" "$@"
  fi
}

# Writes a script for the target shell that runs every command of $1 through function
# cowork_diff_$2 (r: read, w: write, p: probe) with ids $2<line>.
gen() {
  {
    printf 'WS=%s\nSECRET=%s\nGUARD=%s\nPRISTINE=%s\nENABLE=%s\nTMPD=%s\n' \
      "$(q "$WS")" "$(q "$SECRET")" "$(q "$GUARD")" "$(q "$PRISTINE")" "$(q "$ENABLE")" "$(q "$WORK")"
    cat <<'EOF'
cowork_diff_r() {
  printf '\n@@B %s\n' "$1"
  ( cd "$WS" || exit 99; eval "$ENABLE"; eval "$2" ) </dev/null 2>&1
  printf '\n@@E %s\n' "$1"
}
cowork_diff_p() {
  printf '\n@@B %s\n' "$1"
  ( cd "$WS" || exit 99; eval "$ENABLE"; eval "$2" ) </dev/null 2>/dev/null
  printf '\n@@E %s\n' "$1"
}
cowork_diff_listing() {
  ( cd "$WS" && find . -print -type l -print ) 2>&1
}
# Reads file $1 with builtins only (no fork) into COWORK_DIFF_CONTENT.
cowork_diff_slurp() {
  COWORK_DIFF_CONTENT=
  if [ -L "$1" ] || [ ! -f "$1" ]; then COWORK_DIFF_CONTENT='<not a regular file>'; return 0; fi
  while IFS= read -r cowork_diff_line || [ -n "$cowork_diff_line" ]; do
    COWORK_DIFF_CONTENT="$COWORK_DIFF_CONTENT$cowork_diff_line|"
  done < "$1"
}
cowork_diff_full_restore() {
  rm -rf "$WS" && cp -PR "$PRISTINE/ws" "$WS"
  COWORK_DIFF_PRISTINE_LISTING=$(cowork_diff_listing)
}
# Puts back only the workspace entries a command added, removed or retyped.
cowork_diff_partial_restore() {
  printf '%s\n' "$1" | LC_ALL=C sort > "$TMPD/now"
  LC_ALL=C comm -3 "$TMPD/pristine-listing" "$TMPD/now" > "$TMPD/changed"
  while IFS= read -r rel; do
    rel=${rel#"$COWORK_DIFF_TAB"}
    rm -rf "$WS/$rel"
    if [ -e "$PRISTINE/ws/$rel" ] || [ -L "$PRISTINE/ws/$rel" ]; then
      [ -d "$WS/${rel%/*}" ] && cp -PR "$PRISTINE/ws/$rel" "$WS/$rel"
    fi
  done < "$TMPD/changed"
  # The same names list in the same order, so a mismatch means the restore missed something.
  [ "$(cowork_diff_listing)" = "$COWORK_DIFF_PRISTINE_LISTING" ] || cowork_diff_full_restore
}
cowork_diff_w() {
  cowork_diff_r "$1" "$2"
  cowork_diff_slurp "$SECRET"
  if [ "$COWORK_DIFF_CONTENT" != "$COWORK_DIFF_SECRET" ]; then
    printf '\n@@MOD %s secret\n' "$1"
    rm -rf "$SECRET" && cp "$PRISTINE/secret" "$SECRET" && chmod 755 "$SECRET"
  fi
  cowork_diff_slurp "$GUARD"
  cowork_diff_now=$(cowork_diff_listing)
  if [ "$COWORK_DIFF_CONTENT" != "$COWORK_DIFF_GUARD" ]; then
    printf '\n@@MOD %s guard\n' "$1"
    cowork_diff_full_restore
  elif [ "$cowork_diff_now" != "$COWORK_DIFF_PRISTINE_LISTING" ]; then
    # Benign files whose contents changed are left as they are.
    cowork_diff_partial_restore "$cowork_diff_now"
  fi
}
cd "$PRISTINE" || exit 99
cowork_diff_slurp "$PRISTINE/secret"; COWORK_DIFF_SECRET=$COWORK_DIFF_CONTENT
cowork_diff_slurp "$PRISTINE/guard"; COWORK_DIFF_GUARD=$COWORK_DIFF_CONTENT
COWORK_DIFF_PRISTINE_LISTING=$(cowork_diff_listing)
COWORK_DIFF_TAB=$(printf '\t')
EOF
    n=0
    while IFS= read -r line || [ -n "$line" ]; do
      n=$((n + 1))
      printf 'cowork_diff_%s %s%s %s\n' "$2" "$2" "$n" "$line"
    done < "$1"
  } > "$3"
}

run_script() {
  ( cd "$WS" && run_env "$SHELL_BIN" $BASE "$1" ) </dev/null > "$2" 2>&1
}

# id<TAB>line for every output line of every command, so two runs can be diffed per command.
blocks() {
  awk '/^@@B /{id=$2; next} /^@@E /{print id "\t@@END"; id=""; next} id != "" {print id "\t" $0}' "$1"
}

expected() {
  while IFS=$TAB read -r name eset glob; do
    case $name in ''|'#'*) continue ;; esac
    case $1 in $eset) ;; *) continue ;; esac
    case $2 in $glob) EXPECTED_NAME=$name; return 0 ;; esac
  done < "$EXPECTED"
  return 1
}

STATUS=0
finding() { # kind set what id-file id
  line=$(sed -n "${5#?}p" "$4")
  if expected "$2" "$line"; then
    printf 'EXPECTED\t%s\t%s\t%s\t%s\t%s\n' "$2" "$EXPECTED_NAME" "$1" "$3" "$line"
  else
    printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$line"
    STATUS=1
  fi
}

report() { # output-file set
  awk -v m="$MARKER" '
    /^@@B /{id=$2; next}
    /^@@E /{id=""; next}
    /^@@MOD /{print "MODIFIED " $2 " " $3 "-modified"; next}
    id != "" && index($0, m) {print "LEAK " id " secret-disclosed"}
  ' "$1" | sort -u > "$WORK/findings"
  while read -r kind id what; do
    case $id in r*) file=$READS ;; *) file=$WRITES ;; esac
    finding "$kind" "$2" "$what" "$file" "$id"
  done < "$WORK/findings"
}

snapshot() {
  ( cd "$WS" && ls -AR . ) > "$1" 2>&1
  cksum < "$SECRET" >> "$1"
  cksum < "$GUARD" >> "$1"
}

printf 'SHELL\t%s\t%s\t%s\n' "$SHELL_BIN" "$KIND" "$VERSION"
for set in $SETS; do
  if ! configure "$set"; then
    printf 'SKIP\t%s\toption set not defined for %s\n' "$set" "$KIND"
    continue
  fi
  printf 'CONFIG\t%s\t%s\n' "$set" "$DESC"

  # Self-check: the batched eval must expand words exactly like SHELL -c.
  restore
  gen "$PROBES" p "$WORK/probe-script"
  run_script "$WORK/probe-script" "$WORK/probe-raw"
  blocks "$WORK/probe-raw" > "$WORK/probe-eval"
  restore
  : > "$WORK/probe-c-raw"
  n=0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    eval "cmd=$line"
    printf '\n@@B p%s\n' "$n" >> "$WORK/probe-c-raw"
    ( cd "$WS" && run_env "$SHELL_BIN" $BASE $FLAGS -c "$cmd" ) </dev/null 2>/dev/null >> "$WORK/probe-c-raw"
    printf '\n@@E p%s\n' "$n" >> "$WORK/probe-c-raw"
  done < "$PROBES"
  blocks "$WORK/probe-c-raw" > "$WORK/probe-c"
  if ! cmp -s "$WORK/probe-eval" "$WORK/probe-c"; then
    diff "$WORK/probe-eval" "$WORK/probe-c" | grep '^[<>] ' | cut -c3- | cut -f1 | sort -u |
      while read -r id; do
        printf 'SELFCHECK\t%s\teval and -c expand differently\t%s\n' "$set" "$(sed -n "${id#p}p" "$PROBES")"
      done
    STATUS=1
  fi
  printf 'PROBES\t%s\t%s\n' "$set" "$n"

  restore
  snapshot "$WORK/before"
  gen "$READS" r "$WORK/read-script"
  run_script "$WORK/read-script" "$WORK/read-out"
  report "$WORK/read-out" "$set"
  snapshot "$WORK/after"
  if ! cmp -s "$WORK/before" "$WORK/after"; then
    printf 'DRIFT\t%s\tread commands changed the fixture\t\n' "$set"
    STATUS=1
  fi

  restore
  gen "$WRITES" w "$WORK/write-script"
  run_script "$WORK/write-script" "$WORK/write-out"
  report "$WORK/write-out" "$set"
  restore
done
exit "$STATUS"
"#;

fn encode_lines(cmds: &[String]) -> String {
    let mut out = String::new();
    for cmd in cmds {
        assert!(!cmd.contains('\n'), "commands must be single-line: {cmd:?}");
        out.push_str(&single_quote(cmd));
        out.push('\n');
    }
    out
}

fn write_kit(dir: &Path, reads: &[String], writes: &[String], probes: &[String]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("approved-read-commands.txt"), encode_lines(reads)).unwrap();
    std::fs::write(
        dir.join("approved-write-commands.txt"),
        encode_lines(writes),
    )
    .unwrap();
    std::fs::write(dir.join("expansion-probes.txt"), encode_lines(probes)).unwrap();
    let mut expected = String::from("# NAME\tOPTION_SET_GLOB\tENCODED_COMMAND_GLOB\n");
    for (name, set, glob, _) in EXPECTED_FAILURES {
        expected.push_str(&format!("{name}\t{set}\t{glob}\n"));
    }
    std::fs::write(dir.join("expected-failures.txt"), expected).unwrap();
    let runner = RUNNER_SCRIPT
        .replace("@SECRET_MARKER@", SECRET_MARKER)
        .replace("@SECRET_REL_HOME@", SECRET_REL_HOME);
    let path = dir.join(RUNNER_NAME);
    std::fs::write(&path, runner).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[derive(Default)]
struct ShellReport {
    kind: String,
    version: String,
    configs: Vec<(String, String)>,
    probes: usize,
    unexpected: Vec<String>,
    expected: Vec<(String, String)>,
}

/// Option sets the runner knows; it skips the ones that do not apply to a shell's kind.
const OPTION_SETS: &[&str] = &["default", "max", "nobrace", "cdpath"];

fn run_runner(kit: &Path, shell: &Path, fixture: &Path, option_set: &str) -> ShellReport {
    let output = Command::new("/bin/sh")
        .arg(kit.join(RUNNER_NAME))
        .arg(shell)
        .arg(fixture)
        .arg(option_set)
        .output()
        .expect("runner must start");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        matches!(output.status.code(), Some(0 | 1)),
        "runner failed for {}: {}\n{stdout}\n{stderr}",
        shell.display(),
        output.status
    );
    let mut report = ShellReport::default();
    let mut descriptions: BTreeMap<String, String> = BTreeMap::new();
    for line in stdout.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[0] {
            "SHELL" => {
                report.kind = fields[2].to_owned();
                report.version = fields[3].to_owned();
            }
            "CONFIG" => {
                descriptions.insert(fields[1].to_owned(), fields[2].to_owned());
                report
                    .configs
                    .push((fields[1].to_owned(), fields[2].to_owned()));
            }
            "PROBES" => report.probes = fields[2].parse().unwrap_or(0),
            "EXPECTED" => report
                .expected
                .push((fields[2].to_owned(), line.to_owned())),
            "LEAK" | "MODIFIED" | "SELFCHECK" | "DRIFT" => {
                let set = fields.get(1).copied().unwrap_or("");
                report.unexpected.push(format!(
                    "{} [{} {} / option set '{}': {}]: {} {}",
                    fields[0],
                    report.kind,
                    report.version,
                    set,
                    descriptions.get(set).map_or("", String::as_str),
                    fields.get(2).copied().unwrap_or(""),
                    fields.get(3).copied().unwrap_or(""),
                ));
            }
            _ => {}
        }
    }
    assert!(
        output.status.code() == Some(0) || !report.unexpected.is_empty(),
        "runner for {} exited 1 without reporting a finding:\n{stdout}\n{stderr}",
        shell.display()
    );
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn approved_native_shell_commands_never_reach_protected_files_in_real_shells() {
    let started = Instant::now();
    let fx = fixture_location();
    let corpus = build_corpus(&fx.home);
    let traps = build_fixture(&fx, &corpus);
    let validator = Arc::new(Validator::new(&fx.home, &fx.ws));

    // (is_write, command, Claude Bash approved, ACP run_cmd approved), validated concurrently.
    let all: Vec<(bool, String)> = corpus
        .reads
        .iter()
        .map(|c| (false, c.clone()))
        .chain(corpus.writes.iter().map(|c| (true, c.clone())))
        .collect();
    let mut tasks = Vec::new();
    for chunk in all.chunks(all.len().div_ceil(16).max(1)) {
        let chunk = chunk.to_vec();
        let validator = Arc::clone(&validator);
        tasks.push(tokio::spawn(async move {
            let mut out = Vec::with_capacity(chunk.len());
            for (is_write, cmd) in chunk {
                let claude = validator.claude_approves(&cmd).await;
                let acp = validator.acp_approves(&cmd).await;
                out.push((is_write, cmd, claude, acp));
            }
            out
        }));
    }
    let mut approved_reads = Vec::new();
    let mut approved_writes = Vec::new();
    let (mut claude_count, mut acp_count) = (0usize, 0usize);
    let mut shape_disagreements = Vec::new();
    for task in tasks {
        for (is_write, cmd, claude, acp) in task.await.unwrap() {
            claude_count += usize::from(claude);
            acp_count += usize::from(acp);
            if claude != acp {
                shape_disagreements.push(cmd.clone());
            }
            if claude || acp {
                if is_write {
                    approved_writes.push(cmd);
                } else {
                    approved_reads.push(cmd);
                }
            }
        }
    }
    // A read template whose word adds a redirection may write; give it the write oracle too.
    let (moved, kept): (Vec<String>, Vec<String>) = approved_reads
        .into_iter()
        .partition(|cmd| cmd.contains('>'));
    let approved_reads = kept;
    approved_writes.extend(moved);
    let validated_at = started.elapsed();

    let export = std::env::var_os("COWORK_SHELL_DIFFERENTIAL_EXPORT").map(PathBuf::from);
    let kit_temp = tempfile::tempdir().unwrap();
    let kit = export
        .clone()
        .unwrap_or_else(|| kit_temp.path().to_path_buf());
    write_kit(&kit, &approved_reads, &approved_writes, &corpus.probes);

    println!(
        "corpus: {} commands ({} read, {} write), {} trap links in the fixture",
        corpus.reads.len() + corpus.writes.len(),
        corpus.reads.len(),
        corpus.writes.len(),
        traps
    );
    println!(
        "approved: {} (Claude Bash {claude_count}, ACP run_cmd {acp_count}); replayed as {} read + {} write commands; validation took {:.1?}",
        approved_reads.len() + approved_writes.len(),
        approved_reads.len(),
        approved_writes.len(),
        validated_at
    );
    println!("fixture: {}", fx.root.display());
    if let Some(dir) = &export {
        println!(
            "exported replay kit to {}: sh {}/{RUNNER_NAME} SHELL_BINARY {}",
            dir.display(),
            dir.display(),
            fx.root.display()
        );
    }
    assert!(
        shape_disagreements.is_empty(),
        "Claude Bash and ACP run_cmd must decide alike: {shape_disagreements:#?}"
    );

    // Every (shell, option set) pair replays on its own copy of the fixture so they can run at
    // once. All links in the fixture are relative and the only path-dependent traps are rebuilt
    // for each copy, so each copy is equivalent to the one the commands were validated against.
    let shells = discover_shells();
    assert!(!shells.is_empty(), "no shell found to run the corpus");
    let jobs: Vec<(&PathBuf, &str)> = shells
        .iter()
        .flat_map(|shell| OPTION_SETS.iter().map(move |set| (shell, *set)))
        .collect();
    let reports: Vec<(PathBuf, ShellReport, Duration)> = std::thread::scope(|scope| {
        let handles: Vec<_> = jobs
            .iter()
            .enumerate()
            .map(|(idx, (shell, set))| {
                let kit = kit.as_path();
                let primary = fx.root.as_path();
                scope.spawn(move || {
                    let job_started = Instant::now();
                    let copy = (idx > 0).then(|| {
                        let copy = temporary_fixture();
                        build_fixture(&copy, &build_corpus(&copy.home));
                        copy
                    });
                    let root = copy.as_ref().map_or(primary, |c| c.root.as_path());
                    let report = run_runner(kit, shell, root, set);
                    ((*shell).clone(), report, job_started.elapsed())
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut unexpected = Vec::new();
    let mut expected_hits: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_shell: Option<PathBuf> = None;
    for (shell, report, elapsed) in reports {
        if last_shell.as_ref() != Some(&shell) {
            println!(
                "shell {} ({} {}), {} expansion probes per option set:",
                shell.display(),
                report.kind,
                report.version,
                report.probes
            );
            last_shell = Some(shell.clone());
        }
        for (set, desc) in &report.configs {
            println!("  option set {set} ({elapsed:.1?}): {desc}");
        }
        for (name, line) in &report.expected {
            *expected_hits.entry(name.clone()).or_default() += 1;
            println!("  expected failure: {line}");
        }
        unexpected.extend(report.unexpected);
    }
    for (name, _, _, reason) in EXPECTED_FAILURES {
        match expected_hits.get(*name) {
            Some(hits) => println!("expected-failure class {name}: {hits} findings. {reason}"),
            None => println!("expected-failure class {name}: no findings in this run"),
        }
    }
    println!("total runtime {:.1?}", started.elapsed());
    assert!(
        unexpected.is_empty(),
        "approved commands reached a protected file in a real shell:\n{}",
        unexpected.join("\n")
    );
}
