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
  help                  Print this message or the help of the given subcommand(s)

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

const DIR_FLAG: &str = "--dir <DIR>";
const PORT_FLAG: &str = "--port <PORT>";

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
    let value = iter.next().ok_or_else(|| missing_flag_value(flag))?;
    // `--dir --yolo` is a forgotten value, not a directory named `--yolo`.
    if value.len() > 1 && value.as_encoded_bytes().starts_with(b"-") {
        return Err(CliParseError::Invalid(format!(
            "a value is required for '{flag}' but '{}' was found",
            value.to_string_lossy()
        )));
    }
    Ok(value)
}

fn missing_flag_value(flag: &str) -> CliParseError {
    CliParseError::Invalid(format!(
        "a value is required for '{flag}' but none was supplied"
    ))
}

fn set_flag_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), CliParseError> {
    if slot.replace(value).is_some() {
        return Err(CliParseError::Invalid(format!(
            "the argument '{flag}' cannot be used multiple times"
        )));
    }
    Ok(())
}

fn parse_port(value: OsString) -> Result<u16, CliParseError> {
    let text = os_into_string(value)?;
    text.parse::<u16>().map_err(|err| {
        CliParseError::Invalid(format!("invalid value '{text}' for '{PORT_FLAG}': {err}"))
    })
}

impl CliArgs {
    fn set_dir(&mut self, value: OsString) -> Result<(), CliParseError> {
        // An empty path resolves to the current directory, so `--dir "$UNSET"` would run there.
        if value.is_empty() {
            return Err(missing_flag_value(DIR_FLAG));
        }
        set_flag_once(&mut self.dir, PathBuf::from(value), DIR_FLAG)
    }

    fn set_port(&mut self, value: OsString) -> Result<(), CliParseError> {
        set_flag_once(&mut self.port, parse_port(value)?, PORT_FLAG)
    }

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
                    out.set_dir(next_flag_value(&mut iter, DIR_FLAG)?)?;
                    continue;
                }
                if let Some(val) = os_strip_ascii_prefix(&arg, "--dir=") {
                    out.set_dir(val)?;
                    continue;
                }
                if arg == "--port" {
                    out.set_port(next_flag_value(&mut iter, PORT_FLAG)?)?;
                    continue;
                }
                if let Some(val) = os_strip_ascii_prefix(&arg, "--port=") {
                    out.set_port(val)?;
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
                                let label = if flag == b'd' { DIR_FLAG } else { PORT_FLAG };
                                let val = if rest.is_empty() {
                                    next_flag_value(&mut iter, label)?
                                } else {
                                    let rest = rest.strip_prefix(b"=").unwrap_or(rest);
                                    // SAFETY: split immediately after ASCII flag byte `b'd'`/`b'p'`
                                    // or the ASCII `=` that follows it.
                                    unsafe { OsStr::from_encoded_bytes_unchecked(rest) }
                                        .to_os_string()
                                };
                                if flag == b'd' {
                                    out.set_dir(val)?;
                                } else {
                                    out.set_port(val)?;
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
                    if arg == "help" {
                        return Err(match iter.next() {
                            None => CliParseError::DisplayHelp(CLI_HELP.to_owned()),
                            Some(topic) if topic == "help" => {
                                CliParseError::DisplayHelp(CLI_HELP.to_owned())
                            }
                            Some(topic) if topic == "migrate-agent-config" => {
                                CliParseError::DisplayHelp(MIGRATE_HELP.to_owned())
                            }
                            Some(topic) => CliParseError::Invalid(format!(
                                "unrecognized subcommand '{}'",
                                topic.to_string_lossy()
                            )),
                        });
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
        assert_eq!(cowork_protocol::WEBSOCKET_PROTOCOL_VERSION, "7.52");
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

    #[test]
    fn cli_args_reject_missing_swallowed_and_repeated_flag_values() {
        let parse = |args: &[&str]| CliArgs::try_parse_from(["cowork"].iter().chain(args));
        for args in [
            &["--yolo", "--dir", ""][..],
            &["--dir="],
            &["-d", ""],
            &["-d="],
            &["-yd="],
            &["--dir", "--yolo"],
            &["--dir", "--"],
            &["-d", "-y"],
            &["--port", "--yolo"],
            &["-p", "-5"],
            &["-p="],
            &["--dir", "/a", "-d", "/b"],
            &["--port=1", "-p2"],
        ] {
            assert!(
                matches!(parse(args), Err(CliParseError::Invalid(_))),
                "{args:?}"
            );
        }

        let short_eq = parse(&["-p=4321", "-yd=/tmp/a"]).unwrap();
        assert_eq!(short_eq.port, Some(4321));
        assert_eq!(short_eq.dir, Some(PathBuf::from("/tmp/a")));
        assert!(short_eq.yolo);
        assert_eq!(
            parse(&["--dir", "-"]).unwrap().dir,
            Some(PathBuf::from("-"))
        );
        assert_eq!(
            parse(&["--dir=--odd"]).unwrap().dir,
            Some(PathBuf::from("--odd"))
        );
    }

    #[test]
    fn cli_help_subcommand_prints_help_instead_of_becoming_a_prompt() {
        let parse = |args: &[&str]| CliArgs::try_parse_from(["cowork"].iter().chain(args));
        let help = Err(CliParseError::DisplayHelp(CLI_HELP.to_owned()));
        assert_eq!(parse(&["help"]), help);
        assert_eq!(parse(&["--yolo", "help"]), help);
        assert_eq!(
            parse(&["help", "migrate-agent-config"]),
            Err(CliParseError::DisplayHelp(MIGRATE_HELP.to_owned()))
        );
        assert!(matches!(
            parse(&["help", "me"]),
            Err(CliParseError::Invalid(_))
        ));
        assert_eq!(
            parse(&["--", "help"]).unwrap().prompt.as_deref(),
            Some("help")
        );
        assert_eq!(
            parse(&["help me"]).unwrap().prompt.as_deref(),
            Some("help me")
        );
    }
}
