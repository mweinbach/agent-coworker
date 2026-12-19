//! `updater-fragment-*.json` inputs, signed `schema: 1` manifest assembly, and verification.
//!
//! A fragment is written by one platform's packaging job and lists the update targets that job
//! uploaded:
//!
//! ```json
//! {
//!   "platformKey": "macos-aarch64",
//!   "version": "1.4.0",
//!   "targets": [
//!     { "targetKey": "darwin-aarch64", "fileName": "Cowork_1.4.0_aarch64.app.tar.zst",
//!       "size": 123456, "sha256": "<64 hex>" }
//!   ]
//! }
//! ```

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rune_update::model::Checksum;
use rune_update::packaging::manifest::{
    ManifestBuildInput, TargetArtifactInput, build_and_sign_manifest,
};
use rune_update::trust::{
    TargetSigningMeta, public_key_from_secret, target_signing_message, verify_signature_strict,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const DEFAULT_OWNER: &str = "mweinbach";
pub const DEFAULT_REPO: &str = "agent-coworker";
/// Environment variable holding the base64 32-byte Ed25519 signing seed.
pub const SIGNING_KEY_ENV: &str = "COWORK_UPDATER_SIGNING_KEY";

/// Manifest identity fields covered by every target signature. The desktop app expects exactly
/// these values (`crates/cowork-desktop/src/native/updater.rs`).
#[derive(Clone, Copy, Debug)]
pub struct ReleaseIdentity {
    pub app: &'static str,
    pub artifact: &'static str,
    pub channel: &'static str,
}

impl Default for ReleaseIdentity {
    fn default() -> Self {
        Self {
            app: "cowork",
            artifact: "desktop",
            channel: "stable",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FragmentTarget {
    pub target_key: String,
    pub file_name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Fragment {
    pub platform_key: String,
    pub version: String,
    pub targets: Vec<FragmentTarget>,
}

pub struct ManifestParams<'a> {
    pub identity: ReleaseIdentity,
    pub version: &'a str,
    pub tag: &'a str,
    pub owner: &'a str,
    pub repo: &'a str,
    pub sequence: u64,
    pub notes: Option<&'a str>,
}

/// Reads the base64 signing seed from [`SIGNING_KEY_ENV`], or `None` when it is unset or blank.
pub fn signing_key_from_env() -> Result<Option<Zeroizing<[u8; 32]>>> {
    let Ok(raw) = std::env::var(SIGNING_KEY_ENV) else {
        return Ok(None);
    };
    let raw = Zeroizing::new(raw);
    if raw.trim().is_empty() {
        return Ok(None);
    }
    decode_signing_key(&raw).map(Some)
}

pub fn decode_signing_key(raw: &str) -> Result<Zeroizing<[u8; 32]>> {
    let bytes = Zeroizing::new(
        STANDARD
            .decode(raw.trim())
            .map_err(|_| anyhow!("{SIGNING_KEY_ENV} is not valid base64"))?,
    );
    let mut seed = Zeroizing::new([0u8; 32]);
    if bytes.len() != 32 {
        bail!(
            "{SIGNING_KEY_ENV} must decode to 32 bytes, got {}",
            bytes.len()
        );
    }
    seed.copy_from_slice(&bytes);
    Ok(seed)
}

pub fn decode_public_key(raw: &str) -> Result<[u8; 32]> {
    let bytes = STANDARD
        .decode(raw.trim())
        .map_err(|_| anyhow!("public key is not valid base64"))?;
    bytes
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("public key must decode to 32 bytes, got {}", v.len()))
}

pub fn public_key_base64(secret: &[u8; 32]) -> String {
    STANDARD.encode(public_key_from_secret(secret))
}

pub fn release_download_prefix(owner: &str, repo: &str, tag: &str) -> String {
    format!("https://github.com/{owner}/{repo}/releases/download/{tag}/")
}

/// Reads every `updater-fragment-*.json` under `dir`, sorted by path.
pub fn read_fragments(dir: &Path) -> Result<Vec<Fragment>> {
    let mut files = Vec::new();
    collect_fragment_files(dir, &mut files)?;
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let raw = std::fs::read_to_string(&file)
            .with_context(|| format!("reading {}", file.display()))?;
        let fragment: Fragment = serde_json::from_str(&raw)
            .with_context(|| format!("malformed updater fragment {}", file.display()))?;
        out.push(fragment);
    }
    if out.is_empty() {
        bail!(
            "no updater-fragment-*.json files found in {}",
            dir.display()
        );
    }
    Ok(out)
}

fn collect_fragment_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let ty = entry.file_type()?;
        if ty.is_dir() {
            collect_fragment_files(&path, out)?;
        } else if ty.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("updater-fragment-") && n.ends_with(".json"))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// Builds the `latest.json` body, signing every target when `secret` is given.
pub fn build_manifest(
    params: &ManifestParams<'_>,
    fragments: &[Fragment],
    secret: Option<&[u8; 32]>,
) -> Result<String> {
    let version = params.version.trim().trim_start_matches('v');
    if version.is_empty() {
        bail!("--version must not be empty");
    }
    let prefix = release_download_prefix(params.owner, params.repo, params.tag.trim());
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for fragment in fragments {
        if fragment.version.trim().trim_start_matches('v') != version {
            bail!(
                "fragment {} is for version {}, expected {version}",
                fragment.platform_key,
                fragment.version
            );
        }
        for target in &fragment.targets {
            if !seen.insert(target.target_key.clone()) {
                bail!("duplicate update target {}", target.target_key);
            }
            if !is_safe_file_name(&target.file_name) {
                bail!(
                    "target {} has an unsafe file name {:?}",
                    target.target_key,
                    target.file_name
                );
            }
            let checksum = Checksum::from_hex_sha256(&target.sha256)
                .map_err(|e| anyhow!("target {}: {e}", target.target_key))?;
            targets.push(TargetArtifactInput {
                target_key: target.target_key.clone(),
                url: format!("{prefix}{}", encode_path_segment(&target.file_name)),
                size: target.size,
                checksum,
                patches: Vec::new(),
            });
        }
    }
    let input = ManifestBuildInput {
        app: params.identity.app.to_owned(),
        artifact: params.identity.artifact.to_owned(),
        channel: params.identity.channel.to_owned(),
        sequence: params.sequence,
        version: version.to_owned(),
        rollout_percent: 100,
        required: false,
        notes: params
            .notes
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        targets,
    };
    build_and_sign_manifest(&input, secret).map_err(|e| anyhow!("building manifest: {e}"))
}

/// Percent-encodes a file name for use as one URL path segment.
fn encode_path_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_path_segment(seg: &str) -> Result<String> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = seg
                .get(i + 1..i + 3)
                .ok_or_else(|| anyhow!("bad percent-encoding in {seg:?}"))?;
            out.push(u8::from_str_radix(hex, 16).context("bad percent-encoding")?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("URL file name is not UTF-8")
}

pub struct VerifyParams<'a> {
    pub body: &'a str,
    pub public_key_b64: &'a str,
    pub payload_dir: &'a Path,
    pub identity: ReleaseIdentity,
    pub expected_version: Option<&'a str>,
    pub expected_url_prefix: Option<String>,
    pub require_targets: &'a [String],
}

#[derive(Debug)]
pub struct VerifyReport {
    pub version: String,
    pub targets: Vec<String>,
}

#[derive(Deserialize)]
struct ManifestDoc {
    schema: u64,
    app: String,
    artifact: String,
    channel: String,
    sequence: u64,
    release: ReleaseDoc,
}

#[derive(Deserialize)]
struct ReleaseDoc {
    version: String,
    targets: std::collections::BTreeMap<String, TargetDoc>,
}

#[derive(Deserialize)]
struct TargetDoc {
    url: String,
    size: u64,
    sha256: Option<String>,
    signature: Option<String>,
}

/// Checks identity, every target signature, and each payload's size and SHA-256 on disk.
pub fn verify_manifest(params: &VerifyParams<'_>) -> Result<VerifyReport> {
    let doc: ManifestDoc =
        serde_json::from_str(params.body).context("latest.json is not a schema 1 manifest")?;
    if doc.schema != 1 {
        bail!("unsupported manifest schema {}", doc.schema);
    }
    let id = params.identity;
    if (
        doc.app.as_str(),
        doc.artifact.as_str(),
        doc.channel.as_str(),
    ) != (id.app, id.artifact, id.channel)
    {
        bail!(
            "manifest identity {}/{}/{} does not match {}/{}/{}",
            doc.app,
            doc.artifact,
            doc.channel,
            id.app,
            id.artifact,
            id.channel
        );
    }
    if let Some(expected) = params.expected_version
        && doc.release.version != expected.trim().trim_start_matches('v')
    {
        bail!(
            "manifest version {} does not match expected {expected}",
            doc.release.version
        );
    }
    if let Some(prefix) = &params.expected_url_prefix
        && !prefix.ends_with('/')
    {
        bail!("expected URL prefix {prefix:?} must end with '/'");
    }
    let public_key = decode_public_key(params.public_key_b64)?;
    for required in params.require_targets {
        if !doc.release.targets.contains_key(required) {
            bail!("manifest is missing required target {required}");
        }
    }
    let mut verified = Vec::new();
    for (key, target) in &doc.release.targets {
        let sha = target
            .sha256
            .as_deref()
            .with_context(|| format!("target {key} has no sha256"))?;
        let checksum = Checksum::from_hex_sha256(sha).map_err(|e| anyhow!("target {key}: {e}"))?;
        let signature = target
            .signature
            .as_deref()
            .with_context(|| format!("target {key} is unsigned"))?;
        let message = target_signing_message(TargetSigningMeta {
            app: &doc.app,
            artifact: &doc.artifact,
            channel: &doc.channel,
            sequence: doc.sequence,
            version: &doc.release.version,
            target_key: key,
            size: target.size,
            checksum,
        })
        .map_err(|e| anyhow!("target {key}: {e}"))?;
        verify_signature_strict(&[public_key], &message, signature)
            .map_err(|e| anyhow!("target {key}: {e}"))?;

        let raw_name = if let Some(prefix) = &params.expected_url_prefix {
            let url = &target.url;
            let rest = url
                .strip_prefix(prefix.as_str())
                .with_context(|| format!("target {key} URL {url} is not under {prefix}"))?;
            if rest.is_empty() {
                bail!("target {key} URL has no file name");
            }
            if rest.contains(['/', '\\', '?', '#']) {
                bail!("target {key} URL {url} must name a file directly under {prefix}");
            }
            rest
        } else {
            let raw_name = target
                .url
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .with_context(|| format!("target {key} URL has no file name"))?;
            if raw_name.contains(['\\', '?', '#']) {
                bail!("target {key} URL {} has an invalid file name", target.url);
            }
            raw_name
        };
        let file_name = decode_path_segment(raw_name)?;
        if !is_safe_file_name(&file_name) {
            bail!("target {key} URL names an unsafe file {file_name:?}");
        }
        if params.expected_url_prefix.is_some() && encode_path_segment(&file_name) != raw_name {
            bail!("target {key} URL {} is not canonically encoded", target.url);
        }
        let path = params.payload_dir.join(&file_name);
        let (size, digest) =
            hash_file(&path).with_context(|| format!("target {key}: {}", path.display()))?;
        if size != target.size {
            bail!(
                "target {key}: {file_name} is {size} bytes, manifest says {}",
                target.size
            );
        }
        if !digest.eq_ignore_ascii_case(sha) {
            bail!("target {key}: {file_name} SHA-256 does not match the manifest");
        }
        verified.push(key.clone());
    }
    if verified.is_empty() {
        bail!("manifest has no targets");
    }
    Ok(VerifyReport {
        version: doc.release.version,
        targets: verified,
    })
}

fn hash_file(path: &Path) -> Result<(u64, String)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok((size, digest.iter().map(|b| format!("{b:02x}")).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_payload(dir: &Path, name: &str, bytes: &[u8]) -> FragmentTarget {
        std::fs::write(dir.join(name), bytes).unwrap();
        let (size, sha256) = hash_file(&dir.join(name)).unwrap();
        FragmentTarget {
            target_key: String::new(),
            file_name: name.to_owned(),
            size,
            sha256,
        }
    }

    fn params<'a>(tag: &'a str) -> ManifestParams<'a> {
        ManifestParams {
            identity: ReleaseIdentity::default(),
            version: "1.4.0",
            tag,
            owner: DEFAULT_OWNER,
            repo: DEFAULT_REPO,
            sequence: 1_765_000_000,
            notes: Some("Fixes"),
        }
    }

    #[test]
    fn signed_manifest_verifies_against_payloads() {
        let tmp = tempfile::tempdir().unwrap();
        let mut mac = write_payload(tmp.path(), "Cowork_1.4.0_aarch64.app.tar.zst", b"mac");
        mac.target_key = "darwin-aarch64".into();
        let mut win = write_payload(tmp.path(), "Cowork 1.4.0 x64.tar.zst", b"windows");
        win.target_key = "windows-x86_64".into();
        let fragments = vec![
            Fragment {
                platform_key: "macos-aarch64".into(),
                version: "1.4.0".into(),
                targets: vec![mac],
            },
            Fragment {
                platform_key: "windows-x86_64".into(),
                version: "v1.4.0".into(),
                targets: vec![win],
            },
        ];
        let pair = rune_update::packaging::manifest::generate_keypair().unwrap();
        let body = build_manifest(&params("v1.4.0"), &fragments, Some(pair.secret_key())).unwrap();
        assert!(body.contains("%20"), "file names are URL-encoded: {body}");

        let report = verify_manifest(&VerifyParams {
            body: &body,
            public_key_b64: &pair.public_key_base64(),
            payload_dir: tmp.path(),
            identity: ReleaseIdentity::default(),
            expected_version: Some("1.4.0"),
            expected_url_prefix: Some(release_download_prefix(
                DEFAULT_OWNER,
                DEFAULT_REPO,
                "v1.4.0",
            )),
            require_targets: &["darwin-aarch64".into(), "windows-x86_64".into()],
        })
        .unwrap();
        assert_eq!(report.targets, vec!["darwin-aarch64", "windows-x86_64"]);

        // A different key, a tampered payload, or a wrong tag must all fail.
        let other = rune_update::packaging::manifest::generate_keypair().unwrap();
        let verify = |key: &str, prefix: &str| {
            verify_manifest(&VerifyParams {
                body: &body,
                public_key_b64: key,
                payload_dir: tmp.path(),
                identity: ReleaseIdentity::default(),
                expected_version: None,
                expected_url_prefix: Some(prefix.to_owned()),
                require_targets: &[],
            })
        };
        let good_prefix = release_download_prefix(DEFAULT_OWNER, DEFAULT_REPO, "v1.4.0");
        assert!(verify(&other.public_key_base64(), &good_prefix).is_err());
        assert!(
            verify(
                &pair.public_key_base64(),
                &release_download_prefix(DEFAULT_OWNER, DEFAULT_REPO, "v9.9.9")
            )
            .is_err()
        );
        std::fs::write(tmp.path().join("Cowork_1.4.0_aarch64.app.tar.zst"), b"maX").unwrap();
        assert!(verify(&pair.public_key_base64(), &good_prefix).is_err());
    }

    #[test]
    fn unsigned_manifest_fails_verification() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = write_payload(tmp.path(), "a.AppImage", b"x");
        t.target_key = "linux-x86_64-appimage".into();
        let fragments = vec![Fragment {
            platform_key: "linux-x86_64".into(),
            version: "1.4.0".into(),
            targets: vec![t],
        }];
        let body = build_manifest(&params("v1.4.0"), &fragments, None).unwrap();
        let pair = rune_update::packaging::manifest::generate_keypair().unwrap();
        let err = verify_manifest(&VerifyParams {
            body: &body,
            public_key_b64: &pair.public_key_base64(),
            payload_dir: tmp.path(),
            identity: ReleaseIdentity::default(),
            expected_version: None,
            expected_url_prefix: None,
            require_targets: &[],
        })
        .unwrap_err();
        assert!(err.to_string().contains("unsigned"), "{err}");
    }

    #[test]
    fn rejects_version_mismatch_duplicates_and_unsafe_names() {
        let target = |key: &str, name: &str| FragmentTarget {
            target_key: key.into(),
            file_name: name.into(),
            size: 1,
            sha256: "00".repeat(32),
        };
        let frag = |version: &str, targets| Fragment {
            platform_key: "p".into(),
            version: version.into(),
            targets,
        };
        let p = params("v1.4.0");
        assert!(build_manifest(&p, &[frag("1.3.0", vec![target("a", "a")])], None).is_err());
        assert!(
            build_manifest(
                &p,
                &[frag("1.4.0", vec![target("a", "a"), target("a", "b")])],
                None
            )
            .is_err()
        );
        assert!(build_manifest(&p, &[frag("1.4.0", vec![target("a", "../a")])], None).is_err());
    }

    #[test]
    fn signing_key_round_trips_to_public_key() {
        let pair = rune_update::packaging::manifest::generate_keypair().unwrap();
        let seed = decode_signing_key(&pair.secret_key_base64()).unwrap();
        assert_eq!(public_key_base64(&seed), pair.public_key_base64());
        assert!(decode_signing_key("AAAA").is_err());
    }

    #[test]
    fn rejects_malformed_or_escaped_target_urls() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = write_payload(tmp.path(), "Cowork 1.4.0.tar.zst", b"payload");
        t.target_key = "darwin-aarch64".into();
        let fragments = vec![Fragment {
            platform_key: "macos-aarch64".into(),
            version: "1.4.0".into(),
            targets: vec![t],
        }];
        let pair = rune_update::packaging::manifest::generate_keypair().unwrap();
        let body = build_manifest(&params("v1.4.0"), &fragments, Some(pair.secret_key())).unwrap();
        let prefix = release_download_prefix(DEFAULT_OWNER, DEFAULT_REPO, "v1.4.0");
        let encoded = "Cowork%201.4.0.tar.zst";

        let verify_url = |url: &str, expected_prefix: Option<&str>| {
            let mut doc: serde_json::Value = serde_json::from_str(&body).unwrap();
            doc["release"]["targets"]["darwin-aarch64"]["url"] =
                serde_json::Value::String(url.to_owned());
            let tampered = serde_json::to_string(&doc).unwrap();
            verify_manifest(&VerifyParams {
                body: &tampered,
                public_key_b64: &pair.public_key_base64(),
                payload_dir: tmp.path(),
                identity: ReleaseIdentity::default(),
                expected_version: Some("1.4.0"),
                expected_url_prefix: expected_prefix.map(str::to_owned),
                require_targets: &[],
            })
        };

        assert!(verify_url(&format!("{prefix}{encoded}"), Some(&prefix)).is_ok());
        assert!(verify_url(&format!("{prefix}{encoded}"), None).is_ok());
        let bad_prefix = prefix.trim_end_matches('/');
        assert!(verify_url(&format!("{prefix}{encoded}"), Some(bad_prefix)).is_err());
        assert!(verify_url(&format!("{bad_prefix}{encoded}"), Some(bad_prefix)).is_err());

        for bad in [
            prefix.clone(),
            format!("{prefix}sub/{encoded}"),
            format!("{prefix}../v1.4.0/{encoded}"),
            format!("{prefix}sub\\{encoded}"),
            format!("{prefix}{encoded}?x=1"),
            format!("{prefix}{encoded}#frag"),
            format!("{prefix}?x=/{encoded}"),
            format!("{prefix}#x/{encoded}"),
            format!("{prefix}%43owork%201.4.0.tar.zst"),
            format!("{prefix}Cowork 1.4.0.tar.zst"),
            format!("{prefix}..%2F{encoded}"),
            format!("{prefix}..%5C{encoded}"),
        ] {
            assert!(verify_url(&bad, Some(&prefix)).is_err(), "{bad}");
        }

        for bad in [
            format!("{prefix}{encoded}?x=1"),
            format!("{prefix}{encoded}#frag"),
            format!("{prefix}sub\\{encoded}"),
        ] {
            assert!(verify_url(&bad, None).is_err(), "{bad}");
        }
    }
}
