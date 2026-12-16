//! Release tooling for the desktop self-updater (`rune-update`).
//!
//! - `keygen`: makes the Ed25519 key pair that signs release manifests.
//! - `public-key`: prints the public key for the signing key in `COWORK_UPDATER_SIGNING_KEY`.
//! - `pack`: packs a directory into the `.tar.zst` payload the in-app updater unpacks.
//! - `manifest`: turns per-platform `updater-fragment-*.json` files into a signed `latest.json`.
//! - `verify`: checks a `latest.json` against a public key and the payload files next to it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

mod manifest;

use manifest::{ReleaseIdentity, SIGNING_KEY_ENV};

#[derive(Parser)]
#[command(
    name = "cowork-release",
    about = "Desktop self-updater release tooling"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a new Ed25519 signing key pair (prints JSON with base64 keys).
    Keygen,
    /// Print the base64 public key for the signing key in `COWORK_UPDATER_SIGNING_KEY`.
    PublicKey,
    /// Pack a directory into a deterministic `.tar.zst` update payload.
    Pack {
        /// Directory whose contents are packed.
        #[arg(long)]
        src: PathBuf,
        /// Output `.tar.zst` path.
        #[arg(long)]
        out: PathBuf,
        /// Single top-level directory every entry is placed under (for example `Cowork.app`).
        #[arg(long)]
        root_prefix: Option<String>,
        /// Zstandard level.
        #[arg(long, default_value_t = 19)]
        level: i32,
    },
    /// Build and sign a `schema: 1` `latest.json` from `updater-fragment-*.json` files.
    Manifest {
        /// Directory searched recursively for `updater-fragment-*.json` files.
        #[arg(long)]
        fragments_dir: PathBuf,
        #[arg(long)]
        version: String,
        /// Release tag the payloads are uploaded to.
        #[arg(long)]
        tag: String,
        #[arg(long, default_value = manifest::DEFAULT_OWNER)]
        owner: String,
        #[arg(long, default_value = manifest::DEFAULT_REPO)]
        repo: String,
        /// Monotonic release sequence (clients refuse a manifest older than one they've seen).
        #[arg(long)]
        sequence: u64,
        #[arg(long)]
        notes: Option<String>,
        /// Output path.
        #[arg(long)]
        out: PathBuf,
        /// Write targets without signatures (local testing only; clients reject them).
        #[arg(long)]
        unsigned: bool,
    },
    /// Verify a signed `latest.json` and the payload files it names.
    Verify {
        #[arg(long)]
        manifest: PathBuf,
        /// Base64 Ed25519 public key the app embeds (`COWORK_UPDATER_PUBKEY`).
        #[arg(long)]
        public_key: String,
        /// Directory holding the payload files (defaults to the manifest's directory).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Expected release version.
        #[arg(long)]
        version: Option<String>,
        /// Expected release tag every payload URL must point at.
        #[arg(long)]
        tag: Option<String>,
        #[arg(long, default_value = manifest::DEFAULT_OWNER)]
        owner: String,
        #[arg(long, default_value = manifest::DEFAULT_REPO)]
        repo: String,
        /// Target keys that must be present (comma-separated).
        #[arg(long, value_delimiter = ',')]
        require_targets: Vec<String>,
    },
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
