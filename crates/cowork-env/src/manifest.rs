use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cowork_sandbox::{host_arch, host_platform};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

use crate::error::{EnvError, Result};

/// Official Ed25519 release key identifier (`src/coworkRuntime/trustedKeys.ts`).
pub const OFFICIAL_RUNTIME_KEY_ID: &str = "cowork-runtime-release-1";

/// Official Ed25519 release public key in RFC 8410 SubjectPublicKeyInfo PEM format.
pub const OFFICIAL_RUNTIME_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA0qoRsFDknvXPqHt2sOibJTPThM7rh/1UyU8g9L+fwIw=\n-----END PUBLIC KEY-----";

/// ASN.1 DER SubjectPublicKeyInfo prefix for an Ed25519 32-byte public key (RFC 8410).
const ED25519_SPKI_DER_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Supported Cowork runtime target asset identifiers (`src/coworkRuntime/types.ts`).
pub const SUPPORTED_RUNTIME_ASSETS: [&str; 5] = [
    "macos-arm64",
    "macos-x86",
    "linux-x86",
    "linux-arm64",
    "win-x86",
];

/// Returns the host `(platform, arch)` keys compatible with a canonical `RuntimeAssetId`.
pub fn compatible_hosts_for_asset(asset: &str) -> &'static [&'static str] {
    match asset {
        "macos-arm64" => &["darwin-arm64"],
        "macos-x86" => &["darwin-x64"],
        "linux-x86" => &["linux-x64"],
        "linux-arm64" => &["linux-arm64"],
        "win-x86" => &["win32-x64", "win32-arm64"],
        _ => &[],
    }
}

/// Resolves the Cowork runtime asset identifier for a `(platform, arch)` pair.
pub fn resolve_asset_for_platform(platform: &str, arch: &str) -> Result<String> {
    let host_key = format!("{platform}-{arch}");
    for asset in SUPPORTED_RUNTIME_ASSETS {
        if compatible_hosts_for_asset(asset).contains(&host_key.as_str()) {
            return Ok(asset.to_owned());
        }
    }
    Err(EnvError::UnsupportedHost {
        platform: platform.to_owned(),
        arch: arch.to_owned(),
    })
}

/// Checks whether a manifest `asset` (and optional `compatibleHosts`) is runnable on `(platform, arch)`.
pub fn is_asset_compatible_with_host(
    asset: &str,
    platform: &str,
    arch: &str,
    compatible_hosts: &[String],
) -> bool {
    let host_key = format!("{platform}-{arch}");
    let asset_ok = compatible_hosts_for_asset(asset).contains(&host_key.as_str())
        || resolve_asset_for_platform(platform, arch).ok().as_deref() == Some(asset);
    if !asset_ok {
        return false;
    }
    if !compatible_hosts.is_empty() && !compatible_hosts.iter().any(|h| h == &host_key) {
        return false;
    }
    true
}

/// Canonical release archive filename for a v1 runtime asset (`cowork-runtime-<asset>.zip`).
pub fn runtime_asset_file_name(asset: &str) -> String {
    format!("cowork-runtime-{asset}.zip")
}

/// Canonical GitHub release tag for a `YYYY-MM-DD` runtime version (`runtime-<version>`).
pub fn runtime_release_tag(version: &str) -> Result<String> {
    validate_runtime_version(version)?;
    Ok(format!("runtime-{version}"))
}

/// Validates that a runtime version is a canonical `YYYY-MM-DD` calendar date without traversal characters.
pub fn validate_runtime_version(version: &str) -> Result<()> {
    let bytes = version.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit);
    if !shape_ok || chrono::NaiveDate::parse_from_str(version, "%Y-%m-%d").is_err() {
        return Err(EnvError::Manifest(format!(
            "Runtime version must be a valid YYYY-MM-DD date, received {version:?}"
        )));
    }
    Ok(())
}

/// Resolves the Cowork runtime asset identifier for the current host.
pub fn resolve_host_asset() -> Result<String> {
    resolve_asset_for_platform(host_platform(), host_arch())
}

/// Returns `true` when `encoded` is a non-canonical compressed Edwards25519 point (`y >= p` or
/// negative sign bit for `x = 0`) or lies in the 8-element torsion subgroup (matching
/// `ed25519-dalek::VerifyingKey::verify_strict` / `curve25519_dalek::constants::EIGHT_TORSION`).
pub(crate) fn is_non_canonical_or_small_order_ed25519_point(encoded: &[u8; 32]) -> bool {
    // p = 2^255 - 19: reject y >= p (little-endian low 255 bits).
    let y_low_255_top = encoded[31] & 0x7f;
    if y_low_255_top == 0x7f && encoded[1..31].iter().all(|&b| b == 0xff) && encoded[0] >= 0xed {
        return true;
    }

    // The 8 canonical torsion points collapse to 5 unique y-coordinates (ignoring the sign bit
    // in bit 255, which also rejects the 2 non-canonical sign-bit encodings of x = 0 at y = 1
    // and y = p - 1):
    // - order 1: (0, 1)    -> 0100..0000
    // - order 2: (0, p-1)  -> ecff..ff7f
    // - order 4: (±i, 0)   -> 0000..0000 / 0000..0080
    // - order 8 (4 points) -> 26e8..fc05 / ..fc85 and c717..037a / ..03fa
    const TORSION_Y: [[u8; 32]; 5] = [
        [0u8; 32],
        [
            0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0,
        ],
        [
            0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0x7f,
        ],
        [
            0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef,
            0x98, 0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88,
            0x6d, 0x53, 0xfc, 0x05,
        ],
        [
            0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10,
            0x67, 0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77,
            0x92, 0xac, 0x03, 0x7a,
        ],
    ];

    let mut y = *encoded;
    y[31] &= 0x7f;
    TORSION_Y.contains(&y)
}

/// Parses an Ed25519 verifying key from SPKI PEM, 44-byte SPKI DER base64, raw 32-byte base64, or
/// 64-char hex. Rejects non-canonical and small-order torsion points here; full curve-point
/// membership is enforced at verify time by `aws_lc_rs::signature::ED25519`.
pub fn parse_ed25519_verifying_key(encoded: &str) -> Result<[u8; 32]> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return Err(EnvError::Signature("Empty Ed25519 public key".to_owned()));
    }

    let body: String = if trimmed.contains("-----BEGIN PUBLIC KEY-----") {
        trimmed
            .lines()
            .map(str::trim)
            .filter(|line| {
                !line.is_empty()
                    && !line.starts_with("-----BEGIN ")
                    && !line.starts_with("-----END ")
            })
            .collect()
    } else {
        trimmed.chars().filter(|c| !c.is_whitespace()).collect()
    };

    let raw_bytes = if body.len() == 64 && body.bytes().all(|b| b.is_ascii_hexdigit()) {
        data_encoding::HEXLOWER_PERMISSIVE
            .decode(body.as_bytes())
            .map_err(|e| EnvError::Signature(format!("Invalid hex Ed25519 key: {e}")))?
    } else {
        BASE64
            .decode(body.as_bytes())
            .map_err(|e| EnvError::Signature(format!("Invalid base64/PEM Ed25519 key: {e}")))?
    };

    let key_bytes: [u8; 32] = if raw_bytes.len() == 32 {
        raw_bytes
            .try_into()
            .map_err(|_| EnvError::Signature("Invalid 32-byte Ed25519 key".to_owned()))?
    } else if raw_bytes.len() == 44 && raw_bytes.starts_with(&ED25519_SPKI_DER_PREFIX) {
        raw_bytes[12..44]
            .try_into()
            .map_err(|_| EnvError::Signature("Invalid SPKI Ed25519 key slice".to_owned()))?
    } else {
        return Err(EnvError::Signature(format!(
            "Unsupported Ed25519 public key byte length {} (expected 32 raw or 44 SPKI DER)",
            raw_bytes.len()
        )));
    };

    if is_non_canonical_or_small_order_ed25519_point(&key_bytes) {
        return Err(EnvError::Signature(
            "Invalid Ed25519 public key: non-canonical or small-order point".to_owned(),
        ));
    }

    Ok(key_bytes)
}

/// Derives the raw 32-byte Ed25519 public key for a 32-byte signing seed.
#[cfg(any(test, feature = "test-support"))]
pub fn ed25519_public_key_bytes_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};

    let key_pair =
        Ed25519KeyPair::from_seed_unchecked(seed).expect("valid 32-byte Ed25519 signing seed");
    key_pair
        .public_key()
        .as_ref()
        .try_into()
        .expect("Ed25519 public key is 32 bytes")
}

/// Derives the RFC 8410 SPKI PEM Ed25519 public key for a 32-byte signing seed.
#[cfg(any(test, feature = "test-support"))]
pub fn ed25519_public_key_pem_from_seed(seed: &[u8; 32]) -> String {
    let pub_bytes = ed25519_public_key_bytes_from_seed(seed);
    let mut spki = [0u8; 44];
    spki[..12].copy_from_slice(&ED25519_SPKI_DER_PREFIX);
    spki[12..].copy_from_slice(&pub_bytes);
    format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----",
        BASE64.encode(&spki)
    )
}

/// Key ring of trusted Ed25519 release public keys indexed by `keyId`.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeyRing {
    keys: HashMap<String, [u8; 32]>,
}

impl TrustedKeyRing {
    pub fn empty() -> Self {
        Self {
            keys: HashMap::new(),
        }
    }

    /// Creates a key ring initialized with `TRUSTED_COWORK_RUNTIME_KEYS`.
    pub fn with_official_defaults() -> Self {
        let mut ring = Self::empty();
        if let Ok(vk) = parse_ed25519_verifying_key(OFFICIAL_RUNTIME_PUBLIC_KEY_PEM) {
            ring.insert_verifying_key(OFFICIAL_RUNTIME_KEY_ID, vk);
        }
        ring
    }

    pub fn insert_verifying_key(&mut self, key_id: impl Into<String>, key: [u8; 32]) {
        self.keys.insert(key_id.into(), key);
    }

    pub fn get(&self, key_id: &str) -> Option<&[u8; 32]> {
        self.keys.get(key_id)
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// Modular v2 `.tar.zst` runtime pack identifiers (`core`, `python-wheels`, `libreoffice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RuntimePackId {
    #[serde(rename = "core")]
    Core,
    #[serde(rename = "python-wheels")]
    PythonWheels,
    #[serde(rename = "libreoffice")]
    LibreOffice,
}

impl RuntimePackId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::PythonWheels => "python-wheels",
            Self::LibreOffice => "libreoffice",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "core" => Ok(Self::Core),
            "python-wheels" => Ok(Self::PythonWheels),
            "libreoffice" => Ok(Self::LibreOffice),
            other => Err(EnvError::Manifest(format!(
                "Unsupported runtime v2 pack id: {other:?}"
            ))),
        }
    }
}

impl std::fmt::Display for RuntimePackId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Phases emitted during runtime bootstrap (`waiting`, `downloading`, `installing`, `ready`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeBootstrapPhase {
    Waiting,
    Downloading,
    Installing,
    Ready,
}

impl RuntimeBootstrapPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Downloading => "downloading",
            Self::Installing => "installing",
            Self::Ready => "ready",
        }
    }
}

/// Wire-compatible runtime bootstrap progress payload (`schema.runtime.ts` parity).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeBootstrapProgress {
    pub phase: RuntimeBootstrapPhase,
    pub version: String,
    pub transferred_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
}

/// NDJSON startup event emitted on stdout when `--json` + `COWORK_DESKTOP_STARTUP_EVENTS=1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartupProgressEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub component: String,
    pub progress: RuntimeBootstrapProgress,
}

impl StartupProgressEvent {
    pub fn new(progress: RuntimeBootstrapProgress) -> Self {
        Self {
            event_type: "server_startup_progress".to_owned(),
            component: "cowork-runtime".to_owned(),
            progress,
        }
    }

    pub fn waiting(version: impl Into<String>) -> Self {
        Self::new(RuntimeBootstrapProgress {
            phase: RuntimeBootstrapPhase::Waiting,
            version: version.into(),
            transferred_bytes: None,
            total_bytes: None,
            percent: None,
        })
    }

    pub fn downloading(
        version: impl Into<String>,
        transferred_bytes: Option<u64>,
        total_bytes: Option<u64>,
        percent: Option<u8>,
    ) -> Self {
        Self::new(RuntimeBootstrapProgress {
            phase: RuntimeBootstrapPhase::Downloading,
            version: version.into(),
            transferred_bytes,
            total_bytes,
            percent,
        })
    }

    pub fn installing(version: impl Into<String>) -> Self {
        Self::new(RuntimeBootstrapProgress {
            phase: RuntimeBootstrapPhase::Installing,
            version: version.into(),
            transferred_bytes: None,
            total_bytes: None,
            percent: None,
        })
    }

    pub fn ready(version: impl Into<String>) -> Self {
        Self::new(RuntimeBootstrapProgress {
            phase: RuntimeBootstrapPhase::Ready,
            version: version.into(),
            transferred_bytes: None,
            total_bytes: None,
            percent: Some(100),
        })
    }
}

/// Formats a `StartupProgressEvent` as a single NDJSON line (without trailing newline).
pub fn format_ndjson_progress_event(event: &StartupProgressEvent) -> String {
    serde_json::to_string(event).unwrap_or_else(|_| {
        "{\"type\":\"server_startup_progress\",\"component\":\"cowork-runtime\"}".to_owned()
    })
}

pub type RuntimeProgressCallback = Arc<dyn Fn(StartupProgressEvent) + Send + Sync>;

/// Relative POSIX paths declared inside `runtime.json` (`CoworkRuntimeManifest.paths`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestPaths {
    pub bin: String,
    pub node: String,
    pub python: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    pub node_modules: String,
    pub node_resolver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_tool_package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnpm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poppler_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdftoppm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdfinfo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heif_convert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jxr_dec_app: Option<String>,
    #[serde(
        default,
        rename = "libreOffice",
        alias = "libreoffice",
        skip_serializing_if = "Option::is_none"
    )]
    pub libreoffice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soffice: Option<String>,
    #[serde(
        default,
        rename = "libreOfficeBinary",
        alias = "libreofficeBinary",
        skip_serializing_if = "Option::is_none"
    )]
    pub libreoffice_binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wheelhouse: Option<String>,
}

/// Source provenance metadata in v1 `runtime.json` (`CoworkRuntimeManifest.source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestSource {
    pub kind: String,
    pub bundle_version: String,
    pub target_platform: String,
    pub target_arch: String,
}

/// Component entry in v1 `runtime.json` (`CoworkRuntimeComponent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestComponent {
    pub id: String,
    pub strategy: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Dual-format `components` representation supporting v1 `Array<CoworkRuntimeComponent>` and v2 maps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RuntimeComponents {
    List(Vec<RuntimeManifestComponent>),
    Map(BTreeMap<String, String>),
}

impl Default for RuntimeComponents {
    fn default() -> Self {
        Self::List(Vec::new())
    }
}

/// Bundled tool version summary in v1 `runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestVersions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnpm: Option<String>,
    #[serde(
        default,
        rename = "libreOffice",
        alias = "libreoffice",
        skip_serializing_if = "Option::is_none"
    )]
    pub libreoffice: Option<String>,
}

/// Payload size metadata in v1 `runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestPayload {
    pub file_count: u64,
    pub unpacked_bytes: u64,
}

/// Integrity pointer metadata in v1 `runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifestIntegrityRef {
    pub algorithm: String,
    pub key_id: String,
    pub manifest: String,
    pub signature: String,
}

/// Top-level `runtime.json` manifest inside an extracted Cowork runtime root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifest {
    pub schema_version: u32,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    pub asset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_file_name: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compatible_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RuntimeManifestSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed_packs: Vec<String>,
    #[serde(default)]
    pub components: RuntimeComponents,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<RuntimeManifestVersions>,
    pub paths: RuntimeManifestPaths,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<RuntimeManifestPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<RuntimeManifestIntegrityRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub python_packages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_packages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_symlinks: Vec<String>,
}

/// Entry kind inside a signed integrity manifest (`file` or `symlink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntegrityEntryKind {
    File,
    Symlink,
}

/// Per-file cryptographic digest record inside `runtime-integrity.json` or `pack-integrity.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrityFileEntry {
    pub path: String,
    pub kind: IntegrityEntryKind,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Signed `runtime-integrity.json` manifest covering every file & symlink in a runtime root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeIntegrityManifest {
    pub schema_version: u32,
    pub algorithm: String,
    pub key_id: String,
    pub runtime_version: String,
    pub asset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<RuntimePackId>,
    pub files: Vec<IntegrityFileEntry>,
    #[serde(default)]
    pub components: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub entrypoints: BTreeMap<String, Vec<String>>,
}

/// Detached Ed25519 signature envelope (`runtime-integrity.sig` / `pack-integrity.sig`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSignatureEnvelope {
    pub schema_version: u32,
    pub algorithm: String,
    pub key_id: String,
    pub signature: String,
}

/// Metadata inside a modular v2 `.tar.zst` pack (`pack.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePackManifest {
    pub schema_version: u32,
    pub pack_id: RuntimePackId,
    pub version: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub arch: String,
    pub asset: String,
    pub created_at: String,
    #[serde(default)]
    pub components: BTreeMap<String, String>,
    #[serde(default)]
    pub provided_paths: BTreeMap<String, String>,
    #[serde(default)]
    pub trusted_symlinks: Vec<String>,
}

fn default_pointer_schema_version() -> u32 {
    1
}

/// Active runtime pointer stored at `<homedir>/.cowork/runtime/current.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRuntimePointer {
    #[serde(default = "default_pointer_schema_version")]
    pub schema_version: u32,
    pub version: String,
    pub asset: String,
    pub installed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed_packs: Vec<String>,
}

/// Validates that a runtime `asset` identifier is a single safe path segment without traversal.
pub fn validate_runtime_asset(asset: &str) -> Result<()> {
    let trimmed = asset.trim();
    if trimmed.is_empty()
        || trimmed != asset
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.contains(':')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(EnvError::Manifest(format!(
            "Invalid runtime asset identifier: {asset:?}"
        )));
    }
    Ok(())
}

impl InstalledRuntimePointer {
    /// Resolves the on-disk runtime directory for this pointer (`runtime_dir` override if set,
    /// else `<homedir>/.cowork/runtime/<version>`, with fallback to `versions/<version>/<asset>`).
    pub fn resolve_runtime_dir(&self, homedir: &Path) -> Result<PathBuf> {
        validate_runtime_version(&self.version)?;
        validate_runtime_asset(&self.asset)?;
        if let Some(explicit) = self
            .runtime_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(PathBuf::from(explicit));
        }
        let rt_root = homedir.join(".cowork").join("runtime");
        let canonical_v1 = rt_root.join(&self.version);
        if canonical_v1.is_dir() {
            return Ok(canonical_v1);
        }
        let versioned_asset = rt_root
            .join("versions")
            .join(&self.version)
            .join(&self.asset);
        if versioned_asset.is_dir() {
            return Ok(versioned_asset);
        }
        Ok(canonical_v1)
    }
}

/// Resolved absolute runtime paths inside a verified Cowork runtime directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
    pub bin: PathBuf,
    pub node: PathBuf,
    pub python: PathBuf,
    pub git: Option<PathBuf>,
    pub node_modules: PathBuf,
    pub node_resolver: PathBuf,
    pub poppler_bin: Option<PathBuf>,
    pub pdftoppm: Option<PathBuf>,
    pub libreoffice: Option<PathBuf>,
    pub soffice: Option<PathBuf>,
    pub libreoffice_binary: Option<PathBuf>,
    pub uv: Option<PathBuf>,
    pub wheelhouse: Option<PathBuf>,
}

impl RuntimeManifestPaths {
    /// Every `(json key, relative path)` pair declared by the manifest.
    fn entries(&self) -> Vec<(&'static str, &str)> {
        let mut out = vec![
            ("bin", self.bin.as_str()),
            ("node", self.node.as_str()),
            ("python", self.python.as_str()),
            ("nodeModules", self.node_modules.as_str()),
            ("nodeResolver", self.node_resolver.as_str()),
        ];
        for (key, value) in [
            ("git", &self.git),
            ("artifactToolPackage", &self.artifact_tool_package),
            ("pnpm", &self.pnpm),
            ("popplerBin", &self.poppler_bin),
            ("pdftoppm", &self.pdftoppm),
            ("pdfinfo", &self.pdfinfo),
            ("heifConvert", &self.heif_convert),
            ("jxrDecApp", &self.jxr_dec_app),
            ("libreOffice", &self.libreoffice),
            ("soffice", &self.soffice),
            ("libreOfficeBinary", &self.libreoffice_binary),
            ("uv", &self.uv),
            ("wheelhouse", &self.wheelhouse),
        ] {
            if let Some(v) = value {
                out.push((key, v.as_str()));
            }
        }
        out
    }

    /// TS `parseRuntimeManifest` `assertSafeRelativePath`: every `paths.*` entry must be a
    /// normalized relative POSIX path (no absolute path, drive/UNC prefix, backslash, or `..`).
    pub fn validate(&self) -> Result<()> {
        for (key, value) in self.entries() {
            crate::archive::assert_safe_relative_runtime_path(value, &format!("paths.{key}"))
                .map_err(|e| EnvError::Manifest(format!("Invalid runtime manifest: {e}")))?;
        }
        Ok(())
    }
}

impl RuntimePaths {
    /// Resolves manifest-relative paths under `root_dir`, rejecting any entry that is not a safe
    /// relative path or that resolves (lexically or through symlinks) outside `root_dir`.
    /// `Path::join` would otherwise discard `root_dir` for an absolute entry.
    pub fn from_manifest_paths(root_dir: &Path, rel: &RuntimeManifestPaths) -> Result<Self> {
        rel.validate()?;
        let root_canonical = cowork_config::canonicalize_sync(root_dir);
        let resolve = |key: &str, p: &str| -> Result<PathBuf> {
            let clean =
                crate::archive::assert_safe_relative_runtime_path(p, &format!("paths.{key}"))
                    .map_err(|e| EnvError::Manifest(format!("Invalid runtime manifest: {e}")))?;
            let joined = root_dir.join(&clean);
            let resolved = crate::archive::resolve_path_following_links(&joined)?;
            if !joined.starts_with(root_dir)
                || (resolved != root_canonical && !resolved.starts_with(&root_canonical))
            {
                return Err(EnvError::Manifest(format!(
                    "Runtime manifest paths.{key} escapes runtime root: {p:?}"
                )));
            }
            Ok(joined)
        };
        let resolve_opt = |key: &str, p: &Option<String>| -> Result<Option<PathBuf>> {
            p.as_deref().map(|v| resolve(key, v)).transpose()
        };
        let bin = resolve("bin", &rel.bin)?;
        let uv_from_manifest = match resolve_opt("uv", &rel.uv)? {
            Some(uv) => Some(uv),
            None => {
                let candidate = if cfg!(windows) {
                    bin.join("uv.exe")
                } else {
                    bin.join("uv")
                };
                candidate.is_file().then_some(candidate)
            }
        };
        let wheelhouse_from_manifest = match resolve_opt("wheelhouse", &rel.wheelhouse)? {
            Some(wheels) => Some(wheels),
            None => {
                let candidate = root_dir.join("wheels");
                candidate.is_dir().then_some(candidate)
            }
        };
        Ok(Self {
            bin,
            node: resolve("node", &rel.node)?,
            python: resolve("python", &rel.python)?,
            git: resolve_opt("git", &rel.git)?,
            node_modules: resolve("nodeModules", &rel.node_modules)?,
            node_resolver: resolve("nodeResolver", &rel.node_resolver)?,
            poppler_bin: resolve_opt("popplerBin", &rel.poppler_bin)?,
            pdftoppm: resolve_opt("pdftoppm", &rel.pdftoppm)?,
            libreoffice: resolve_opt("libreOffice", &rel.libreoffice)?,
            soffice: resolve_opt("soffice", &rel.soffice)?,
            libreoffice_binary: resolve_opt("libreOfficeBinary", &rel.libreoffice_binary)?,
            uv: uv_from_manifest,
            wheelhouse: wheelhouse_from_manifest,
        })
    }
}

/// Verified, ready-to-execute Cowork runtime descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRuntime {
    pub version: String,
    pub asset: String,
    pub root_dir: PathBuf,
    pub installed_packs: Vec<String>,
    pub paths: RuntimePaths,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_spki_pem_key_parses_into_ed25519_verifying_key() {
        let vk = parse_ed25519_verifying_key(OFFICIAL_RUNTIME_PUBLIC_KEY_PEM)
            .expect("parse official SPKI PEM");
        assert_eq!(vk.len(), 32);
        let ring = TrustedKeyRing::with_official_defaults();
        assert!(ring.get(OFFICIAL_RUNTIME_KEY_ID).is_some());
    }

    #[test]
    fn rejects_small_order_and_non_canonical_ed25519_points() {
        const BAD_POINTS: [&str; 12] = [
            // 8 canonical torsion points (orders 1, 2, 4, 8)
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0100000000000000000000000000000000000000000000000000000000000000",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            // Non-canonical sign bits for x = 0 (y = 1, y = p - 1)
            "0100000000000000000000000000000000000000000000000000000000000080",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            // Non-canonical y >= p (y = p, y = p + 1)
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        ];

        let valid_pk = ed25519_public_key_bytes_from_seed(&[7u8; 32]);
        assert!(!is_non_canonical_or_small_order_ed25519_point(&valid_pk));

        for hex_pt in BAD_POINTS {
            assert!(
                parse_ed25519_verifying_key(hex_pt).is_err(),
                "expected parse_ed25519_verifying_key to reject {hex_pt}"
            );
            let raw: [u8; 32] = data_encoding::HEXLOWER
                .decode(hex_pt.as_bytes())
                .unwrap()
                .try_into()
                .unwrap();

            // Reject as trusted key A even if inserted directly, bypassing parse.
            let mut ring_bad_a = TrustedKeyRing::empty();
            ring_bad_a.insert_verifying_key("bad", raw);
            let mut sig_bad_r = [0u8; 64];
            sig_bad_r[..32].copy_from_slice(&raw);
            let env_bad_r = RuntimeSignatureEnvelope {
                schema_version: 1,
                algorithm: "Ed25519".to_owned(),
                key_id: "bad".to_owned(),
                signature: BASE64.encode(&sig_bad_r),
            };
            let err_a = crate::integrity::verify_ed25519_envelope(b"msg", &env_bad_r, &ring_bad_a)
                .unwrap_err()
                .to_string();
            assert!(
                err_a.contains("small-order"),
                "unexpected error for A={hex_pt}: {err_a}"
            );

            // Reject as signature R with a valid prime-order key A.
            let mut ring_ok = TrustedKeyRing::empty();
            ring_ok.insert_verifying_key("ok", valid_pk);
            let env_ok_r = RuntimeSignatureEnvelope {
                key_id: "ok".to_owned(),
                ..env_bad_r
            };
            let err_r = crate::integrity::verify_ed25519_envelope(b"msg", &env_ok_r, &ring_ok)
                .unwrap_err()
                .to_string();
            assert!(
                err_r.contains("small-order"),
                "unexpected error for R={hex_pt}: {err_r}"
            );
        }
    }
}
