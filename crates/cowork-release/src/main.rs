//! Release tooling for the desktop self-updater (`rune-update`).
//!
//! - `keygen`: makes the Ed25519 key pair that signs release manifests.
//! - `public-key`: prints the public key for the signing key in `COWORK_UPDATER_SIGNING_KEY`.
//! - `pack`: packs a directory into the `.tar.zst` payload the in-app updater unpacks.
//! - `manifest`: turns per-platform `updater-fragment-*.json` files into a signed `latest.json`.
//! - `verify`: checks a `latest.json` against a public key and the payload files next to it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

mod manifest;

use manifest::{ReleaseIdentity, SIGNING_KEY_ENV};

const TOP_USAGE: &str = "\
Desktop self-updater release tooling

Usage: cowork-release <COMMAND>

Commands:
  keygen      Generate a new Ed25519 signing key pair (prints JSON with base64 keys)
  public-key  Print the base64 public key for the signing key in COWORK_UPDATER_SIGNING_KEY
  pack        Pack a directory into a deterministic .tar.zst update payload
  manifest    Build and sign a schema: 1 latest.json from updater-fragment-*.json files
  verify      Verify a signed latest.json and the payload files it names

Options:
  -h, --help  Print help";

const KEYGEN_USAGE: &str = "Usage: cowork-release keygen";
const PUBLIC_KEY_USAGE: &str = "Usage: cowork-release public-key";
const PACK_USAGE: &str = "Usage: cowork-release pack --src <SRC> --out <OUT> [--root-prefix <ROOT_PREFIX>] [--level <LEVEL>]";
const MANIFEST_USAGE: &str = "Usage: cowork-release manifest --fragments-dir <DIR> --version <VERSION> --tag <TAG> [--owner <OWNER>] [--repo <REPO>] --sequence <SEQUENCE> [--notes <NOTES>] --out <OUT> [--unsigned]";
const VERIFY_USAGE: &str = "Usage: cowork-release verify --manifest <MANIFEST> --public-key <PUBLIC_KEY> [--dir <DIR>] [--version <VERSION>] [--tag <TAG>] [--owner <OWNER>] [--repo <REPO>] [--require-targets <TARGETS,...>]";

struct Cli {
    command: Command,
}

enum Command {
    Keygen,
    PublicKey,
    Pack {
        src: PathBuf,
        out: PathBuf,
        root_prefix: Option<String>,
        level: i32,
    },
    Manifest {
        fragments_dir: PathBuf,
        version: String,
        tag: String,
        owner: String,
        repo: String,
        sequence: u64,
        notes: Option<String>,
        out: PathBuf,
        unsigned: bool,
    },
    Verify {
        manifest: PathBuf,
        public_key: String,
        dir: Option<PathBuf>,
        version: Option<String>,
        tag: Option<String>,
        owner: String,
        repo: String,
        require_targets: Vec<String>,
    },
}

enum ParseOutcome {
    Help(&'static str),
    Err(String, &'static str),
}

fn next_flag(
    iter: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    usage: &'static str,
) -> std::result::Result<Option<(String, Option<OsString>)>, ParseOutcome> {
    let Some(raw) = iter.next() else {
        return Ok(None);
    };
    let s = raw.to_str().ok_or_else(|| {
        ParseOutcome::Err(format!("unexpected non-UTF-8 argument {raw:?}"), usage)
    })?;
    if s == "-h" || s == "--help" {
        return Err(ParseOutcome::Help(usage));
    }
    if let Some((flag, val)) = s.split_once('=')
        && flag.starts_with("--")
    {
        return Ok(Some((flag.to_owned(), Some(OsString::from(val)))));
    }
    Ok(Some((s.to_owned(), None)))
}

fn take_os(
    flag: &str,
    inline: Option<OsString>,
    iter: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    usage: &'static str,
) -> std::result::Result<OsString, ParseOutcome> {
    if let Some(value) = inline {
        return Ok(value);
    }
    let value = iter
        .next()
        .ok_or_else(|| ParseOutcome::Err(format!("a value is required for '{flag}'"), usage))?;
    // `--out --unsigned` is a forgotten value, not a file named `--unsigned`.
    if value.len() > 1 && value.as_encoded_bytes().starts_with(b"-") {
        return Err(ParseOutcome::Err(
            format!("a value is required for '{flag}' but {value:?} was found"),
            usage,
        ));
    }
    Ok(value)
}

fn take_string(
    flag: &str,
    inline: Option<OsString>,
    iter: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    usage: &'static str,
) -> std::result::Result<String, ParseOutcome> {
    let val = take_os(flag, inline, iter, usage)?;
    val.into_string().map_err(|bad| {
        ParseOutcome::Err(format!("invalid UTF-8 value for '{flag}': {bad:?}"), usage)
    })
}

fn require<T>(
    val: Option<T>,
    flag: &str,
    usage: &'static str,
) -> std::result::Result<T, ParseOutcome> {
    val.ok_or_else(|| {
        ParseOutcome::Err(
            format!("the following required argument was not provided: {flag}"),
            usage,
        )
    })
}

fn parse_no_args(
    mut iter: std::iter::Peekable<std::vec::IntoIter<OsString>>,
    usage: &'static str,
) -> std::result::Result<(), ParseOutcome> {
    if let Some((arg, _)) = next_flag(&mut iter, usage)? {
        return Err(ParseOutcome::Err(
            format!("unexpected argument '{arg}'"),
            usage,
        ));
    }
    Ok(())
}

impl Cli {
    fn parse() -> Self {
        match Self::try_parse_from(std::env::args_os().skip(1).collect()) {
            Ok(cli) => cli,
            Err(ParseOutcome::Help(usage)) => {
                println!("{usage}");
                std::process::exit(0);
            }
            Err(ParseOutcome::Err(msg, usage)) => {
                eprintln!("error: {msg}\n\n{usage}");
                std::process::exit(2);
            }
        }
    }

    fn try_parse_from(args: Vec<OsString>) -> std::result::Result<Self, ParseOutcome> {
        let mut iter = args.into_iter().peekable();
        let Some(sub_raw) = iter.next() else {
            return Err(ParseOutcome::Err(
                "a subcommand is required".to_owned(),
                TOP_USAGE,
            ));
        };
        let sub = sub_raw.to_str().ok_or_else(|| {
            ParseOutcome::Err(format!("unrecognized subcommand {sub_raw:?}"), TOP_USAGE)
        })?;
        let command = match sub {
            "-h" | "--help" => return Err(ParseOutcome::Help(TOP_USAGE)),
            "keygen" => {
                parse_no_args(iter, KEYGEN_USAGE)?;
                Command::Keygen
            }
            "public-key" => {
                parse_no_args(iter, PUBLIC_KEY_USAGE)?;
                Command::PublicKey
            }
            "pack" => {
                let (mut src, mut out, mut root_prefix, mut level) = (None, None, None, 19_i32);
                while let Some((flag, inline)) = next_flag(&mut iter, PACK_USAGE)? {
                    match flag.as_str() {
                        "--src" => {
                            src = Some(PathBuf::from(take_os(
                                &flag, inline, &mut iter, PACK_USAGE,
                            )?))
                        }
                        "--out" => {
                            out = Some(PathBuf::from(take_os(
                                &flag, inline, &mut iter, PACK_USAGE,
                            )?))
                        }
                        "--root-prefix" => {
                            root_prefix = Some(take_string(&flag, inline, &mut iter, PACK_USAGE)?)
                        }
                        "--level" => {
                            let s = take_string(&flag, inline, &mut iter, PACK_USAGE)?;
                            level = s.parse::<i32>().map_err(|e| {
                                ParseOutcome::Err(
                                    format!("invalid value '{s}' for '--level': {e}"),
                                    PACK_USAGE,
                                )
                            })?;
                        }
                        other => {
                            return Err(ParseOutcome::Err(
                                format!("unexpected argument '{other}'"),
                                PACK_USAGE,
                            ));
                        }
                    }
                }
                Command::Pack {
                    src: require(src, "--src <SRC>", PACK_USAGE)?,
                    out: require(out, "--out <OUT>", PACK_USAGE)?,
                    root_prefix,
                    level,
                }
            }
            "manifest" => {
                let (mut fragments_dir, mut version, mut tag, mut sequence, mut notes, mut out) =
                    (None, None, None, None, None, None);
                let mut owner = manifest::DEFAULT_OWNER.to_owned();
                let mut repo = manifest::DEFAULT_REPO.to_owned();
                let mut unsigned = false;
                while let Some((flag, inline)) = next_flag(&mut iter, MANIFEST_USAGE)? {
                    match flag.as_str() {
                        "--fragments-dir" => {
                            fragments_dir = Some(PathBuf::from(take_os(
                                &flag,
                                inline,
                                &mut iter,
                                MANIFEST_USAGE,
                            )?));
                        }
                        "--version" => {
                            version = Some(take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?)
                        }
                        "--tag" => {
                            tag = Some(take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?)
                        }
                        "--owner" => owner = take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?,
                        "--repo" => repo = take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?,
                        "--sequence" => {
                            let s = take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?;
                            sequence = Some(s.parse::<u64>().map_err(|e| {
                                ParseOutcome::Err(
                                    format!("invalid value '{s}' for '--sequence': {e}"),
                                    MANIFEST_USAGE,
                                )
                            })?);
                        }
                        "--notes" => {
                            notes = Some(take_string(&flag, inline, &mut iter, MANIFEST_USAGE)?)
                        }
                        "--out" => {
                            out = Some(PathBuf::from(take_os(
                                &flag,
                                inline,
                                &mut iter,
                                MANIFEST_USAGE,
                            )?))
                        }
                        "--unsigned" => {
                            if inline.is_some() {
                                return Err(ParseOutcome::Err(
                                    "unexpected value for flag '--unsigned'".to_owned(),
                                    MANIFEST_USAGE,
                                ));
                            }
                            unsigned = true;
                        }
                        other => {
                            return Err(ParseOutcome::Err(
                                format!("unexpected argument '{other}'"),
                                MANIFEST_USAGE,
                            ));
                        }
                    }
                }
                Command::Manifest {
                    fragments_dir: require(fragments_dir, "--fragments-dir <DIR>", MANIFEST_USAGE)?,
                    version: require(version, "--version <VERSION>", MANIFEST_USAGE)?,
                    tag: require(tag, "--tag <TAG>", MANIFEST_USAGE)?,
                    owner,
                    repo,
                    sequence: require(sequence, "--sequence <SEQUENCE>", MANIFEST_USAGE)?,
                    notes,
                    out: require(out, "--out <OUT>", MANIFEST_USAGE)?,
                    unsigned,
                }
            }
            "verify" => {
                let (mut manifest_path, mut public_key, mut dir, mut version, mut tag) =
                    (None, None, None, None, None);
                let mut owner = manifest::DEFAULT_OWNER.to_owned();
                let mut repo = manifest::DEFAULT_REPO.to_owned();
                let mut require_targets = Vec::new();
                while let Some((flag, inline)) = next_flag(&mut iter, VERIFY_USAGE)? {
                    match flag.as_str() {
                        "--manifest" => {
                            manifest_path = Some(PathBuf::from(take_os(
                                &flag,
                                inline,
                                &mut iter,
                                VERIFY_USAGE,
                            )?));
                        }
                        "--public-key" => {
                            public_key = Some(take_string(&flag, inline, &mut iter, VERIFY_USAGE)?)
                        }
                        "--dir" => {
                            dir = Some(PathBuf::from(take_os(
                                &flag,
                                inline,
                                &mut iter,
                                VERIFY_USAGE,
                            )?))
                        }
                        "--version" => {
                            version = Some(take_string(&flag, inline, &mut iter, VERIFY_USAGE)?)
                        }
                        "--tag" => tag = Some(take_string(&flag, inline, &mut iter, VERIFY_USAGE)?),
                        "--owner" => owner = take_string(&flag, inline, &mut iter, VERIFY_USAGE)?,
                        "--repo" => repo = take_string(&flag, inline, &mut iter, VERIFY_USAGE)?,
                        "--require-targets" => {
                            let s = take_string(&flag, inline, &mut iter, VERIFY_USAGE)?;
                            require_targets.extend(
                                s.split(',')
                                    .filter(|part| !part.is_empty())
                                    .map(str::to_owned),
                            );
                        }
                        other => {
                            return Err(ParseOutcome::Err(
                                format!("unexpected argument '{other}'"),
                                VERIFY_USAGE,
                            ));
                        }
                    }
                }
                Command::Verify {
                    manifest: require(manifest_path, "--manifest <MANIFEST>", VERIFY_USAGE)?,
                    public_key: require(public_key, "--public-key <PUBLIC_KEY>", VERIFY_USAGE)?,
                    dir,
                    version,
                    tag,
                    owner,
                    repo,
                    require_targets,
                }
            }
            other => {
                return Err(ParseOutcome::Err(
                    format!("unrecognized subcommand '{other}'"),
                    TOP_USAGE,
                ));
            }
        };
        Ok(Self { command })
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Keygen => {
            let pair = rune_update::packaging::manifest::generate_keypair()
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let out = serde_json::json!({
                "publicKey": pair.public_key_base64(),
                "secretKey": pair.secret_key_base64().as_str(),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Command::PublicKey => {
            let secret = manifest::signing_key_from_env()?
                .with_context(|| format!("{SIGNING_KEY_ENV} is not set"))?;
            println!("{}", manifest::public_key_base64(&secret));
        }
        Command::Pack {
            src,
            out,
            root_prefix,
            level,
        } => pack(&src, &out, root_prefix.as_deref(), level)?,
        Command::Manifest {
            fragments_dir,
            version,
            tag,
            owner,
            repo,
            sequence,
            notes,
            out,
            unsigned,
        } => {
            let secret = if unsigned {
                None
            } else {
                Some(manifest::signing_key_from_env()?.with_context(|| {
                    format!("{SIGNING_KEY_ENV} is not set (pass --unsigned for a local test feed)")
                })?)
            };
            let fragments = manifest::read_fragments(&fragments_dir)?;
            let json = manifest::build_manifest(
                &manifest::ManifestParams {
                    identity: ReleaseIdentity::default(),
                    version: &version,
                    tag: &tag,
                    owner: &owner,
                    repo: &repo,
                    sequence,
                    notes: notes.as_deref(),
                },
                &fragments,
                secret.as_deref(),
            )?;
            if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&out, json).with_context(|| format!("writing {}", out.display()))?;
            eprintln!(
                "[cowork-release] wrote {} ({} target(s), {})",
                out.display(),
                fragments.iter().map(|f| f.targets.len()).sum::<usize>(),
                if unsigned { "unsigned" } else { "signed" }
            );
        }
        Command::Verify {
            manifest: manifest_path,
            public_key,
            dir,
            version,
            tag,
            owner,
            repo,
            require_targets,
        } => {
            let dir = match dir {
                Some(d) => d,
                None => manifest_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from(".")),
            };
            let body = std::fs::read_to_string(&manifest_path)
                .with_context(|| format!("reading {}", manifest_path.display()))?;
            let report = manifest::verify_manifest(&manifest::VerifyParams {
                body: &body,
                public_key_b64: &public_key,
                payload_dir: &dir,
                identity: ReleaseIdentity::default(),
                expected_version: version.as_deref(),
                expected_url_prefix: tag
                    .as_deref()
                    .map(|t| manifest::release_download_prefix(&owner, &repo, t)),
                require_targets: &require_targets,
            })?;
            eprintln!(
                "[cowork-release] verified {} v{} ({} target(s): {})",
                manifest_path.display(),
                report.version,
                report.targets.len(),
                report.targets.join(", ")
            );
        }
    }
    Ok(())
}

fn pack(src: &Path, out: &Path, root_prefix: Option<&str>, level: i32) -> Result<()> {
    if !src.is_dir() {
        bail!("pack source {} is not a directory", src.display());
    }
    let opts = rune_update::tar_zst::PackOptions {
        root_prefix,
        zstd_level: level,
        ..Default::default()
    };
    let stats = rune_update::tar_zst::pack_dir(src, out, &opts)
        .map_err(|e| anyhow::anyhow!("packing {}: {e}", src.display()))?;
    eprintln!(
        "[cowork-release] packed {} -> {} ({} files, {} dirs, {} symlinks, {} bytes uncompressed)",
        src.display(),
        out.display(),
        stats.files,
        stats.dirs,
        stats.symlinks,
        stats.uncompressed_bytes
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_flags_do_not_swallow_the_next_flag() {
        let parse = |args: &[&str]| Cli::try_parse_from(args.iter().map(OsString::from).collect());
        for args in [
            ["pack", "--src", "--out", "/tmp/out"],
            ["verify", "--manifest", "/tmp/latest.json", "--public-key"],
        ] {
            assert!(matches!(parse(&args), Err(ParseOutcome::Err(..))));
        }
        assert!(matches!(
            parse(&["pack", "--src", "/tmp/in", "--out=--odd"]).map(|cli| cli.command),
            Ok(Command::Pack { out, .. }) if out == Path::new("--odd")
        ));
    }
}
