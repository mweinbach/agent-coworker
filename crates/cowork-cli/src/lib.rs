//! `cowork-cli` — Transport & Entrypoint Layer (`cowork` binary).
//!
//! Module boundaries owned by this crate:
//! - **Interactive terminal REPL (`rustyline`)**: Drives an in-process or loopback `cowork-server`
//!   session over the `cowork-protocol` JSON-RPC-lite contract (`cowork.jsonrpc.v1`).
//! - **Slash command router**: Supports `/help`, `/provider`, `/model`, `/reasoning`, `/tools`,
//!   `/skills`, `/mcp`, `/sessions`, `/resume`, `/new`, `/clear`, and `/exit`.
//! - **Terminal output sanitization**: Strips every control sequence except SGR (and every
//!   C0/C1 control except `\n`/`\t`) from server- and model-supplied text before it reaches the
//!   terminal, statefully across streamed deltas; interactive prompt fields escape all controls
//!   (hardened TS `sanitizeTerminalOutput`).
//! - **CLI state store**: Persists per-workspace last active thread IDs in
//!   `~/.cowork/state/cli-state.json` with `0600` private permissions.

pub mod client;
pub mod parser;
pub mod repl;
pub mod sanitize_terminal;
pub mod state_store;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;

use cowork_config::{
    MigrateAgentConfigOptions, env_map_from_process, format_agent_config_migration_report,
    migrate_agent_config, resolve_home_dir,
};

pub use client::ReplRpcClient;
pub use parser::{ParsedReplCommand, parse_repl_input};
pub use repl::{
    ReplOptions, run_repl_interactive, run_repl_scripted, run_repl_scripted_with_interrupt,
};
pub use sanitize_terminal::sanitize_terminal_output;
pub use state_store::{
    cli_state_file_path, get_stored_session_for_cwd, repl_history_file_path,
    set_stored_session_for_cwd,
};

/// Canonical interactive REPL slash commands supported by `cowork`.
pub const REPL_SLASH_COMMANDS: [&str; 12] = [
    "/help",
    "/provider",
    "/model",
    "/reasoning",
    "/tools",
    "/skills",
    "/mcp",
    "/sessions",
    "/resume",
    "/new",
    "/clear",
    "/exit",
];

const CLI_VERSION: &str = concat!("cowork ", env!("CARGO_PKG_VERSION"), "\n");
const CLI_HELP: &str = "\
Cowork interactive AI coworker CLI

Usage: cowork [OPTIONS] [PROMPT] [COMMAND]

Commands:
  migrate-agent-config  Migrate legacy .agent configuration directories into .cowork

Arguments:
  [PROMPT]  Optional one-shot prompt executed non-interactively before exiting

Options:
  -d, --dir <DIR>    Workspace directory to open
  -p, --port <PORT>  Loopback TCP port for the embedded harness server (`0` selects an ephemeral port)
  -c, --cli          Explicit CLI REPL flag (accepted for compatibility with legacy `src/index.ts --cli`)
  -y, --yolo         Disable interactive approval prompts for local experiments
  -h, --help         Print help
  -V, --version      Print version
";
const MIGRATE_HELP: &str = "\
Migrate legacy .agent configuration directories into .cowork

Usage: cowork migrate-agent-config

Options:
  -h, --help  Print help
";

/// Error or early-exit signal returned by [`CliArgs::try_parse_from`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliParseError {
    /// Caller requested help via `-h` or `--help` (exit status 0).
    DisplayHelp(String),
    /// Caller requested version via `-V` or `--version` (exit status 0).
    DisplayVersion(String),
    /// Invalid flag, missing or malformed value, or unexpected argument (exit status 2).
    Invalid(String),
}

impl fmt::Display for CliParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DisplayHelp(msg) | Self::DisplayVersion(msg) | Self::Invalid(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for CliParseError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliSubcommand {
    /// Migrate legacy `.agent` configuration directories into `.cowork`.
    MigrateAgentConfig,
    /// Internal helper invoked by the embedded server's OS sandbox.
    SandboxExec { args: Vec<String> },
}

/// Command-line interface for the `cowork` interactive REPL and headless runner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliArgs {
    /// Workspace directory to open.
    pub dir: Option<PathBuf>,

    /// Loopback TCP port for the embedded harness server (`0` selects an ephemeral port).
    pub port: Option<u16>,

    /// Explicit CLI REPL flag (accepted for compatibility with legacy `src/index.ts --cli`).
    pub cli: bool,

    /// Disable interactive approval prompts for local experiments.
    pub yolo: bool,

    /// Optional administrative subcommand.
    pub subcommand: Option<CliSubcommand>,

    /// Optional one-shot prompt executed non-interactively before exiting.
    pub prompt: Option<String>,
}

fn os_strip_ascii_prefix(s: &OsStr, prefix: &str) -> Option<OsString> {
    debug_assert!(prefix.is_ascii());
    let rest = s.as_encoded_bytes().strip_prefix(prefix.as_bytes())?;
    // SAFETY: `prefix` is ASCII (valid UTF-8), so slicing right after it preserves the
    // `OsStr` self-synchronizing encoding invariant.
    Some(unsafe { OsStr::from_encoded_bytes_unchecked(rest) }.to_os_string())
}

fn os_into_string(value: OsString) -> Result<String, CliParseError> {
    value.into_string().map_err(|raw| {
        CliParseError::Invalid(format!(
            "invalid UTF-8 in argument: '{}'",
            raw.to_string_lossy()
        ))
    })
}

fn next_flag_value(
    iter: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> Result<OsString, CliParseError> {
    iter.next().ok_or_else(|| {
        CliParseError::Invalid(format!(
            "a value is required for '{flag}' but none was supplied"
        ))
    })
}

fn parse_port(value: OsString) -> Result<u16, CliParseError> {
    let text = os_into_string(value)?;
    text.parse::<u16>().map_err(|err| {
        CliParseError::Invalid(format!("invalid value '{text}' for '--port <PORT>': {err}"))
    })
}

impl CliArgs {
    /// Parses CLI arguments from `std::env::args_os()`, exiting on `-h`, `-V`, or parse errors.
    pub fn parse() -> Self {
        match Self::try_parse_from(std::env::args_os()) {
            Ok(args) => args,
            Err(CliParseError::DisplayHelp(msg) | CliParseError::DisplayVersion(msg)) => {
                print!("{msg}");
                std::process::exit(0);
            }
            Err(CliParseError::Invalid(msg)) => {
                eprintln!("error: {msg}\n\nFor more information, try '--help'.");
                std::process::exit(2);
            }
        }
    }

    /// Parses CLI arguments from an iterator whose first element is the program name.
    pub fn try_parse_from<I, T>(iter: I) -> Result<Self, CliParseError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString>,
    {
        let mut iter = iter.into_iter().map(Into::into);
        let _program = iter.next();
        let mut out = Self::default();
        let mut after_double_dash = false;

        while let Some(arg) = iter.next() {
            if !after_double_dash {
                if arg == "--" {
                    after_double_dash = true;
                    continue;
                }
                if arg == "-h" || arg == "--help" {
                    return Err(CliParseError::DisplayHelp(CLI_HELP.to_owned()));
                }
                if arg == "-V" || arg == "--version" {
                    return Err(CliParseError::DisplayVersion(CLI_VERSION.to_owned()));
                }
                if arg == "--cli" {
                    out.cli = true;
                    continue;
                }
                if arg == "--yolo" {
                    out.yolo = true;
                    continue;
                }
                if arg == "--dir" {
                    out.dir = Some(PathBuf::from(next_flag_value(&mut iter, "--dir <DIR>")?));
                    continue;
                }
                if let Some(val) = os_strip_ascii_prefix(&arg, "--dir=") {
                    out.dir = Some(PathBuf::from(val));
                    continue;
                }
                if arg == "--port" {
                    out.port = Some(parse_port(next_flag_value(&mut iter, "--port <PORT>")?)?);
                    continue;
                }
                if let Some(val) = os_strip_ascii_prefix(&arg, "--port=") {
                    out.port = Some(parse_port(val)?);
                    continue;
                }
                if arg.as_encoded_bytes().starts_with(b"--") {
                    return Err(CliParseError::Invalid(format!(
                        "unexpected argument '{}' found",
                        arg.to_string_lossy()
                    )));
                }
                if let Some(cluster) = os_strip_ascii_prefix(&arg, "-")
                    && !cluster.is_empty()
                {
                    let mut bytes = cluster.as_encoded_bytes();
                    while let Some((&flag, rest)) = bytes.split_first() {
                        match flag {
                            b'c' => out.cli = true,
                            b'y' => out.yolo = true,
                            b'h' => return Err(CliParseError::DisplayHelp(CLI_HELP.to_owned())),
                            b'V' => {
                                return Err(CliParseError::DisplayVersion(CLI_VERSION.to_owned()));
                            }
                            b'd' | b'p' => {
                                let label = if flag == b'd' {
                                    "--dir <DIR>"
                                } else {
                                    "--port <PORT>"
                                };
                                let val = if rest.is_empty() {
                                    next_flag_value(&mut iter, label)?
                                } else {
                                    // SAFETY: split immediately after ASCII flag byte `b'd'`/`b'p'`.
                                    unsafe { OsStr::from_encoded_bytes_unchecked(rest) }
                                        .to_os_string()
                                };
                                if flag == b'd' {
                                    out.dir = Some(PathBuf::from(val));
                                } else {
                                    out.port = Some(parse_port(val)?);
                                }
                                break;
                            }
                            _ => {
                                let display = if flag.is_ascii() {
                                    format!("-{}", char::from(flag))
                                } else {
                                    arg.to_string_lossy().into_owned()
                                };
                                return Err(CliParseError::Invalid(format!(
                                    "unexpected argument '{display}' found"
                                )));
                            }
                        }
                        bytes = rest;
                    }
                    continue;
                }
                if out.prompt.is_none() && out.subcommand.is_none() {
                    if arg == "__sandbox-exec" {
                        let mut args = Vec::new();
                        for raw in iter {
                            args.push(os_into_string(raw)?);
                        }
                        out.subcommand = Some(CliSubcommand::SandboxExec { args });
                        break;
                    }
                    if arg == "migrate-agent-config" {
                        if let Some(extra) = iter.next() {
                            if extra == "-h" || extra == "--help" {
                                return Err(CliParseError::DisplayHelp(MIGRATE_HELP.to_owned()));
                            }
                            return Err(CliParseError::Invalid(format!(
                                "unexpected argument '{}' found",
                                extra.to_string_lossy()
                            )));
                        }
                        out.subcommand = Some(CliSubcommand::MigrateAgentConfig);
                        break;
                    }
                }
            }
            if out.prompt.is_some() {
                return Err(CliParseError::Invalid(format!(
                    "unexpected argument '{}' found",
                    arg.to_string_lossy()
                )));
            }
            out.prompt = Some(os_into_string(arg)?);
        }

        Ok(out)
    }
}

/// Entrypoint invoked by `crates/cowork-cli/src/main.rs`.
pub fn run_cli(args: CliArgs) -> anyhow::Result<()> {
    if let Some(CliSubcommand::SandboxExec { args }) = &args.subcommand {
        // Apply seccomp and exec before starting any Tokio worker threads.
        std::process::exit(cowork_sandbox::run_sandbox_exec_cli(args));
    }
    // The REPL hosts `cowork-server` in-process; route its `tracing` events to stderr.
    cowork_server::init_tracing();
    run_client(args)
}

#[tokio::main]
async fn run_client(args: CliArgs) -> anyhow::Result<()> {
    let env = env_map_from_process();
    let working_directory = match args.dir {
        Some(dir) => {
            if dir.is_absolute() {
                dir
            } else {
                std::env::current_dir()?.join(dir)
            }
        }
        None => std::env::current_dir()?,
    };

    let meta = std::fs::metadata(&working_directory).map_err(|_| {
        anyhow::anyhow!("--dir is not a directory: {}", working_directory.display())
    })?;
    if !meta.is_dir() {
        anyhow::bail!("--dir is not a directory: {}", working_directory.display());
    }

    if matches!(args.subcommand, Some(CliSubcommand::MigrateAgentConfig)) {
        let homedir = resolve_home_dir(&env, cowork_config::host_platform());
        let report = migrate_agent_config(MigrateAgentConfigOptions {
            cwd: Some(working_directory),
            homedir: Some(homedir),
        })
        .await?;
        println!("{}", format_agent_config_migration_report(&report));
        return Ok(());
    }

    run_repl_interactive(
        ReplOptions {
            working_directory,
            port: args.port.unwrap_or(0),
            yolo: args.yolo,
            homedir: None,
            built_in_dir: None,
            env,
        },
        args.prompt,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_args_and_slash_commands_match_contract() {
        let args =
            CliArgs::try_parse_from(["cowork", "-d", "/private/tmp/proj", "-p", "0", "--cli"])
                .unwrap();
        assert_eq!(args.dir, Some(PathBuf::from("/private/tmp/proj")));
        assert_eq!(args.port, Some(0));
        assert!(args.cli);
        assert!(!args.yolo);
        assert!(REPL_SLASH_COMMANDS.contains(&"/help"));
        assert!(REPL_SLASH_COMMANDS.contains(&"/exit"));
        assert_eq!(REPL_SLASH_COMMANDS.len(), 12);
        assert_eq!(cowork_protocol::WEBSOCKET_PROTOCOL_VERSION, "7.51");
    }

    #[test]
    fn cli_args_handles_equals_combined_short_flags_prompt_and_subcommands() {
        let eq = CliArgs::try_parse_from([
            "cowork",
            "--dir=/tmp/work",
            "--port=4321",
            "-cy",
            "fix tests",
        ])
        .unwrap();
        assert_eq!(eq.dir, Some(PathBuf::from("/tmp/work")));
        assert_eq!(eq.port, Some(4321));
        assert!(eq.cli && eq.yolo);
        assert_eq!(eq.prompt.as_deref(), Some("fix tests"));
        assert_eq!(eq.subcommand, None);

        let attached = CliArgs::try_parse_from(["cowork", "-cd/tmp/a", "-yp8080"]).unwrap();
        assert_eq!(attached.dir, Some(PathBuf::from("/tmp/a")));
        assert_eq!(attached.port, Some(8080));
        assert!(attached.cli && attached.yolo);

        let dash_prompt = CliArgs::try_parse_from(["cowork", "--", "--not-a-flag"]).unwrap();
        assert_eq!(dash_prompt.prompt.as_deref(), Some("--not-a-flag"));

        let migrate =
            CliArgs::try_parse_from(["cowork", "-d", "/tmp/a", "migrate-agent-config"]).unwrap();
        assert_eq!(migrate.dir, Some(PathBuf::from("/tmp/a")));
        assert_eq!(migrate.subcommand, Some(CliSubcommand::MigrateAgentConfig));

        let sandbox = CliArgs::try_parse_from([
            "cowork",
            "__sandbox-exec",
            "--linux-seccomp",
            "--deny-network",
            "-h",
            "--",
            "/bin/sh",
            "-c",
            "exit 0",
        ])
        .unwrap();
        assert_eq!(
            sandbox.subcommand,
            Some(CliSubcommand::SandboxExec {
                args: vec![
                    "--linux-seccomp".to_owned(),
                    "--deny-network".to_owned(),
                    "-h".to_owned(),
                    "--".to_owned(),
                    "/bin/sh".to_owned(),
                    "-c".to_owned(),
                    "exit 0".to_owned(),
                ],
            })
        );

        let help = CliArgs::try_parse_from(["cowork", "--help"]).unwrap_err();
        match help {
            CliParseError::DisplayHelp(text) => {
                assert!(text.contains("migrate-agent-config"));
                assert!(!text.contains("__sandbox-exec"));
            }
            other => panic!("expected DisplayHelp, got {other:?}"),
        }
        assert_eq!(
            CliArgs::try_parse_from(["cowork", "-V"]),
            Err(CliParseError::DisplayVersion(format!(
                "cowork {}\n",
                env!("CARGO_PKG_VERSION")
            )))
        );
        assert!(matches!(
            CliArgs::try_parse_from(["cowork", "--port=abc"]),
            Err(CliParseError::Invalid(_))
        ));
        assert!(matches!(
            CliArgs::try_parse_from(["cowork", "-d"]),
            Err(CliParseError::Invalid(_))
        ));
        assert!(matches!(
            CliArgs::try_parse_from(["cowork", "--unknown"]),
            Err(CliParseError::Invalid(_))
        ));
        assert!(matches!(
            CliArgs::try_parse_from(["cowork", "one", "two"]),
            Err(CliParseError::Invalid(_))
        ));
    }
}
