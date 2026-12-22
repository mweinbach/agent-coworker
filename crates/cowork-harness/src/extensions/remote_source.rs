use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use url::Url;

use crate::extensions::types::{ExtensionSourceDescriptor, SkillOriginMetadata};

const MAX_GITHUB_REDIRECTS: usize = 5;
const MAX_GITHUB_RAW_TEXT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_GITHUB_API_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_GITHUB_BLOB_BYTES: u64 = 16 * 1024 * 1024;
const MAX_GITHUB_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_GITHUB_BLOB_COUNT: usize = 20_000;

/// RAII owner of a private (`0700` on Unix) temporary staging directory removed on drop.
#[derive(Debug)]
pub struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create_in(base: &Path, prefix: &str) -> std::io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        for _ in 0..64 {
            let candidate = base.join(format!("{prefix}{}", uuid::Uuid::new_v4().simple()));
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to allocate unique temporary directory after 64 attempts",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone)]
pub enum ParsedExtensionSource {
    LocalPath {
        raw: String,
        path: PathBuf,
    },
    GitHub {
        raw: String,
        descriptor_kind: String,
        origin_kind: String,
        owner: String,
        repo: String,
        git_ref: Option<String>,
        subdir: Option<String>,
        raw_url: Option<String>,
    },
}

pub struct MaterializedSource {
    pub root_dir: PathBuf,
    pub descriptor: ExtensionSourceDescriptor,
    pub origin: SkillOriginMetadata,
    pub _temp_guard: Option<TempDirGuard>,
}

pub(crate) fn is_valid_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Accepts a branch, tag or commit name, including `/`-separated ones such as
/// `release/stable`. Every component must be a real name and `..` is refused anywhere, so a ref
/// can never climb out of the repository it is resolved in. Write it into a URL with
/// [`git_ref_url_segment`].
pub(crate) fn validate_git_ref(git_ref: &str) -> Result<(), String> {
    if git_ref.contains("..")
        || git_ref.contains(['\\', '?', '#', '%', '\0'])
        || git_ref.chars().any(|c| c.is_whitespace() || c.is_control())
        || git_ref
            .split('/')
            .any(|part| part.is_empty() || part == ".")
    {
        return Err(format!("Invalid Git ref '{git_ref}'."));
    }
    Ok(())
}

/// A validated ref as a single URL path segment. GitHub's API, raw host and web pages all
/// accept `%2F` for the slashes in a ref, and one segment keeps the ref apart from the path
/// that follows it.
pub(crate) fn git_ref_url_segment(git_ref: &str) -> String {
    git_ref.replace('/', "%2F")
}

/// Inverse of [`git_ref_url_segment`] for a ref read out of a URL path segment.
fn git_ref_from_url_segment(segment: &str) -> String {
    segment.replace("%2F", "/").replace("%2f", "/")
}

pub(crate) fn validate_relative_repo_path(label: &str, rel_path: &str) -> Result<String, String> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains(['\\', '?', '#', '%', '\0'])
        || rel_path.chars().any(|c| c.is_control())
    {
        return Err(format!("Invalid {label} '{rel_path}'."));
    }
    for seg in rel_path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("Invalid {label} '{rel_path}'."));
        }
    }
    Ok(rel_path.to_owned())
}

pub fn parse_extension_source(
    raw: &str,
    cwd: &Path,
    homedir: &Path,
) -> Result<ParsedExtensionSource, String> {
    parse_extension_source_with_policy(raw, cwd, homedir, true)
}

pub(crate) fn parse_extension_source_with_policy(
    raw: &str,
    cwd: &Path,
    homedir: &Path,
    allow_local: bool,
) -> Result<ParsedExtensionSource, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Source must not be empty.".to_owned());
    }

    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with("~/")
    {
        if !allow_local {
            return Err("Local skill/plugin source is not allowed in this context.".to_owned());
        }
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            homedir.join(rest)
        } else {
            let p = PathBuf::from(trimmed);
            if p.is_absolute() { p } else { cwd.join(p) }
        };
        return Ok(ParsedExtensionSource::LocalPath {
            raw: trimmed.to_owned(),
            path: expanded,
        });
    }

    // Parse explicit `scheme://` URLs before probing `cwd` so a workspace directory such as
    // `https:/github.com/...` can never shadow an `https://` URL. Windows drive paths (`C:\...`)
    // do not contain `://` and still fall through to the local check below.
    if trimmed.contains("://") {
        let parsed_url = Url::parse(trimmed)
            .map_err(|e| format!("Invalid remote source URL '{trimmed}': {e}"))?;
        if !matches!(parsed_url.scheme(), "http" | "https") {
            return Err(format!(
                "Unsupported remote URL scheme '{}' in '{trimmed}'.",
                parsed_url.scheme()
            ));
        }
        return parse_remote_source_url(trimmed, &parsed_url);
    }

    if allow_local {
        let candidate_local = cwd.join(trimmed);
        if candidate_local.exists() {
            return Ok(ParsedExtensionSource::LocalPath {
                raw: trimmed.to_owned(),
                path: candidate_local,
            });
        }
    }

    if let Ok(parsed_url) = Url::parse(trimmed) {
        return parse_remote_source_url(trimmed, &parsed_url);
    }

    let (path_part, explicit_ref) = match trimmed.split_once('#') {
        Some((p, r)) => {
            validate_git_ref(r)?;
            (p, Some(r.to_owned()))
        }
        None => (trimmed, None),
    };
    if path_part.contains(['\\', '?', '#', '%', '\0']) || path_part.chars().any(|c| c.is_control())
    {
        return Err(format!("Invalid GitHub shorthand source: '{trimmed}'"));
    }
    let parts: Vec<&str> = path_part.split('/').collect();
    if parts.len() >= 2 {
        if parts
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
        {
            return Err(format!("Invalid GitHub shorthand source: '{trimmed}'"));
        }
        let owner = parts[0].to_owned();
        let repo = parts[1].trim_end_matches(".git").to_owned();
        if !is_valid_github_segment(&owner) || !is_valid_github_segment(&repo) {
            return Err(format!("Invalid GitHub repository in source: '{trimmed}'"));
        }
        let subdir = if parts.len() > 2 {
            let joined = parts[2..].join("/");
            Some(validate_relative_repo_path("subdir", &joined)?)
        } else {
            None
        };
        return Ok(ParsedExtensionSource::GitHub {
            raw: trimmed.to_owned(),
            descriptor_kind: "github_shorthand".to_owned(),
            origin_kind: "github".to_owned(),
            owner,
            repo,
            git_ref: explicit_ref,
            subdir,
            raw_url: None,
        });
    }

    Err(format!("Unrecognized skill/plugin source: '{trimmed}'"))
}

fn parse_remote_source_url(
    trimmed: &str,
    parsed_url: &Url,
) -> Result<ParsedExtensionSource, String> {
    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err(format!(
            "Unsupported remote URL scheme '{}' in '{trimmed}'.",
            parsed_url.scheme()
        ));
    }
    let host = parsed_url
        .host_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let segments: Vec<&str> = parsed_url
        .path_segments()
        .map(|c| c.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    if host == "github.com" || host == "www.github.com" {
        if segments.len() < 2 {
            return Err(format!("Invalid GitHub URL: {trimmed}"));
        }
        let owner = segments[0].to_owned();
        let repo = segments[1].trim_end_matches(".git").to_owned();
        if !is_valid_github_segment(&owner) || !is_valid_github_segment(&repo) {
            return Err(format!("Invalid GitHub repository in URL: {trimmed}"));
        }
        if segments.len() == 2 {
            return Ok(ParsedExtensionSource::GitHub {
                raw: trimmed.to_owned(),
                descriptor_kind: "github_repo".to_owned(),
                origin_kind: "github".to_owned(),
                owner,
                repo,
                git_ref: None,
                subdir: None,
                raw_url: Some(trimmed.to_owned()),
            });
        }
        let mode = segments[2];
        if (mode == "tree" || mode == "blob") && segments.len() >= 4 {
            let git_ref = git_ref_from_url_segment(segments[3]);
            validate_git_ref(&git_ref)?;
            let rest = &segments[4..];
            let subdir = if mode == "blob" {
                github_file_directory_path(rest)
            } else {
                github_tree_directory_path(rest)
            };
            if let Some(ref sub) = subdir {
                validate_relative_repo_path("subdir", sub)?;
            }
            return Ok(ParsedExtensionSource::GitHub {
                raw: trimmed.to_owned(),
                descriptor_kind: if mode == "blob" {
                    "github_blob".to_owned()
                } else {
                    "github_tree".to_owned()
                },
                origin_kind: "github".to_owned(),
                owner,
                repo,
                git_ref: Some(git_ref),
                subdir,
                raw_url: Some(trimmed.to_owned()),
            });
        }
        return Err(format!("Unsupported GitHub URL format: {trimmed}"));
    }

    if host == "raw.githubusercontent.com" && segments.len() >= 4 {
        let owner = segments[0].to_owned();
        let repo = segments[1].to_owned();
        let git_ref = git_ref_from_url_segment(segments[2]);
        if !is_valid_github_segment(&owner) || !is_valid_github_segment(&repo) {
            return Err(format!("Invalid GitHub repository in URL: {trimmed}"));
        }
        validate_git_ref(&git_ref)?;
        let subdir = github_file_directory_path(&segments[3..]);
        if let Some(ref sub) = subdir {
            validate_relative_repo_path("subdir", sub)?;
        }
        return Ok(ParsedExtensionSource::GitHub {
            raw: trimmed.to_owned(),
            descriptor_kind: "github_raw".to_owned(),
            origin_kind: "github".to_owned(),
            owner,
            repo,
            git_ref: Some(git_ref),
            subdir,
            raw_url: Some(trimmed.to_owned()),
        });
    }

    if (host == "skills.sh" || host == "www.skills.sh") && segments.len() >= 2 {
        let owner = segments[0].to_owned();
        let repo = segments[1].to_owned();
        if !is_valid_github_segment(&owner) || !is_valid_github_segment(&repo) {
            return Err(format!("Invalid GitHub repository in URL: {trimmed}"));
        }
        let subdir = if segments.len() >= 3 {
            let joined = format!("skills/{}", segments[2..].join("/"));
            Some(validate_relative_repo_path("subdir", &joined)?)
        } else {
            None
        };
        return Ok(ParsedExtensionSource::GitHub {
            raw: trimmed.to_owned(),
            descriptor_kind: "skills.sh".to_owned(),
            origin_kind: "skills.sh".to_owned(),
            owner,
            repo,
            git_ref: None,
            subdir,
            raw_url: Some(trimmed.to_owned()),
        });
    }

    Err(format!(
        "Unsupported remote URL host '{host}' in '{trimmed}'"
    ))
}

/// Ref encoded in a recorded remote source URL (`/tree/<ref>`, `/blob/<ref>`, raw), or `None`
/// when the URL names no ref (repo root, skills.sh) or is not a recognized remote source.
pub(crate) fn git_ref_from_source_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed_url = Url::parse(trimmed).ok()?;
    match parse_remote_source_url(trimmed, &parsed_url).ok()? {
        ParsedExtensionSource::GitHub { git_ref, .. } => git_ref,
        ParsedExtensionSource::LocalPath { .. } => None,
    }
}

/// Plugin manifest directories whose `plugin.json` links resolve to the enclosing bundle root
/// (TS `PLUGIN_MANIFEST_DIR_NAMES`).
const PLUGIN_MANIFEST_DIR_NAMES: [&str; 2] = [".cowork-plugin", ".codex-plugin"];

fn is_plugin_manifest_dir_name(name: &str) -> bool {
    PLUGIN_MANIFEST_DIR_NAMES.contains(&name)
}

fn join_subdir(segments: &[&str]) -> Option<String> {
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// TS `normalizePluginGitHubDirectoryPath`: blob and raw URLs always name a file, so the source
/// is its directory — except a `.cowork-plugin/plugin.json` or `.codex-plugin/plugin.json`
/// manifest link, which resolves to the enclosing bundle root.
fn github_file_directory_path(file_segments: &[&str]) -> Option<String> {
    let (file_name, mut dir) = file_segments.split_last()?;
    if *file_name == "plugin.json"
        && let Some((manifest_dir, bundle_root)) = dir.split_last()
        && is_plugin_manifest_dir_name(manifest_dir)
    {
        dir = bundle_root;
    }
    join_subdir(dir)
}

/// TS `normalizePluginGitHubTreePath`: a tree URL that points at a plugin manifest directory
/// resolves to the enclosing bundle root.
fn github_tree_directory_path(dir_segments: &[&str]) -> Option<String> {
    match dir_segments.split_last() {
        Some((last, bundle_root)) if is_plugin_manifest_dir_name(last) => join_subdir(bundle_root),
        _ => join_subdir(dir_segments),
    }
}

/// TS `normalizeLocalPluginSourceRoot`: a local plugin manifest directory, or its `plugin.json`,
/// resolves to the enclosing bundle root.
fn normalize_local_source_root(path: &Path, is_file: bool) -> Option<PathBuf> {
    let candidate_root = if is_file { path.parent()? } else { path };
    let in_manifest_dir = candidate_root
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_plugin_manifest_dir_name);
    let names_manifest =
        !is_file || path.file_name().and_then(|n| n.to_str()) == Some("plugin.json");
    if in_manifest_dir
        && names_manifest
        && let Some(bundle_root) = candidate_root.parent()
    {
        return Some(bundle_root.to_path_buf());
    }
    Some(candidate_root.to_path_buf())
}

/// GitHub `default_branch` from repo metadata (TS `fetchGitHubDefaultBranch`). `None` when the
/// metadata is unavailable; the caller then resolves the repository's `HEAD`.
async fn fetch_github_default_branch(
    client: &reqwest::Client,
    api_base: &str,
    owner: &str,
    repo: &str,
) -> Option<String> {
    let resp = client
        .get(format!("{api_base}/repos/{owner}/{repo}"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let bytes = read_response_bytes_bounded(
        resp,
        MAX_GITHUB_API_JSON_BYTES,
        "GitHub repository metadata",
    )
    .await
    .ok()?;
    let meta: GitHubRepoMetaResp = serde_json::from_slice(&bytes).ok()?;
    meta.default_branch
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty())
}

pub fn github_api_base(env: &HashMap<String, String>) -> String {
    env.get("COWORK_GITHUB_API_BASE_URL")
        .map(|s| s.trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_owned())
}

pub fn github_raw_base(env: &HashMap<String, String>) -> String {
    env.get("COWORK_GITHUB_RAW_BASE_URL")
        .map(|s| s.trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://raw.githubusercontent.com".to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if normalized == "localhost" || normalized == "127.0.0.1" || normalized == "::1" {
        return true;
    }
    normalized
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn is_loopback_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(is_loopback_host))
        .unwrap_or(false)
}

fn is_non_global_ipv4(v4: Ipv4Addr) -> bool {
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || matches!(v4.octets(), [100, 64..=127, ..])
}

fn is_non_global_host(host: &str) -> bool {
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if normalized == "localhost" || normalized.ends_with(".localhost") {
        return true;
    }
    match normalized.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_non_global_ipv4(v4),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(is_non_global_ipv4)
        }
        Err(_) => false,
    }
}

fn runtime_env_allows_network(env: &HashMap<String, String>) -> bool {
    env.get("COWORK_RUNTIME_ALLOW_NETWORK")
        .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true)
}

pub fn is_network_allowed_for_github(env: &HashMap<String, String>) -> bool {
    let api = github_api_base(env);
    let raw = github_raw_base(env);
    if is_loopback_url(&api) && is_loopback_url(&raw) {
        return true;
    }
    runtime_env_allows_network(env)
}

fn check_github_redirect(
    previous: &[reqwest::Url],
    next: &reqwest::Url,
    allow_external_network: bool,
) -> Result<(), &'static str> {
    if previous.len() > MAX_GITHUB_REDIRECTS {
        return Err("too many redirects");
    }
    let Some(initial) = previous.first() else {
        return Err("missing initial URL for redirect");
    };
    if !matches!(next.scheme(), "http" | "https") {
        return Err("refused redirect to non-http(s) URL");
    }
    if previous.iter().any(|prev| prev.scheme() == "https") && next.scheme() != "https" {
        return Err("refused redirect downgrading HTTPS to non-HTTPS");
    }
    let initial_host = initial
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or("initial URL missing host")?;
    let next_host = next
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or("redirect target missing host")?;

    let initial_is_loopback = is_loopback_host(&initial_host);
    if !initial_is_loopback && is_non_global_host(&next_host) {
        return Err("refused redirect to private or loopback host");
    }
    if !allow_external_network && !is_loopback_host(&next_host) {
        return Err("refused redirect to non-loopback host while network is disabled");
    }

    let same_origin = initial.scheme() == next.scheme()
        && initial_host == next_host
        && initial.port_or_known_default() == next.port_or_known_default();
    let allowed_github_cross_origin = initial.scheme() == "https"
        && next.scheme() == "https"
        && initial.port_or_known_default() == Some(443)
        && next.port_or_known_default() == Some(443)
        && matches!(initial_host.as_str(), "github.com" | "www.github.com")
        && matches!(
            next_host.as_str(),
            "raw.githubusercontent.com" | "codeload.github.com" | "api.github.com"
        );
    if !same_origin && !allowed_github_cross_origin {
        return Err("refused cross-origin redirect");
    }
    Ok(())
}

fn build_github_http_client(
    timeout: Duration,
    base_urls: &[&str],
    env: &HashMap<String, String>,
) -> Result<reqwest::Client, String> {
    let allow_external_network = runtime_env_allows_network(env);
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        match check_github_redirect(attempt.previous(), attempt.url(), allow_external_network) {
            Ok(()) => attempt.follow(),
            Err(msg) => attempt.error(msg),
        }
    });
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .user_agent("cowork-harness/0.2")
        .redirect(policy);
    if base_urls.iter().any(|u| is_loopback_url(u)) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

async fn read_response_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|len| len > max_bytes) {
        return Err(format!("{label} exceeded the {max_bytes}-byte limit."));
    }
    let initial_cap = usize::try_from(resp.content_length().unwrap_or(0).min(max_bytes))
        .unwrap_or(0)
        .min(1024 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed reading {label}: {e}"))?
    {
        if (buf.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(format!("{label} exceeded the {max_bytes}-byte limit."));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn build_github_raw_url(
    raw_base: &str,
    owner: &str,
    repo: &str,
    git_ref: &str,
    rel_path: &str,
) -> Result<String, String> {
    validate_relative_repo_path("blob path", rel_path)?;
    let mut url = Url::parse(raw_base)
        .map_err(|e| format!("Invalid GitHub raw base URL '{raw_base}': {e}"))?;
    {
        let mut segs = url
            .path_segments_mut()
            .map_err(|()| format!("GitHub raw base URL '{raw_base}' cannot be a base."))?;
        segs.pop_if_empty();
        segs.push(owner);
        segs.push(repo);
        segs.push(git_ref);
        for seg in rel_path.split('/') {
            segs.push(seg);
        }
    }
    Ok(url.into())
}

#[derive(Debug, Deserialize)]
struct GitHubCommitResp {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRepoMetaResp {
    #[serde(default)]
    default_branch: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubTreeEntry {
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
}

#[derive(Debug, Deserialize)]
struct GitHubTreeResp {
    tree: Vec<GitHubTreeEntry>,
}

pub async fn fetch_github_raw_text(
    env: &HashMap<String, String>,
    owner: &str,
    repo: &str,
    git_ref: &str,
    rel_path: &str,
) -> Result<String, String> {
    if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
        return Err(format!("Invalid GitHub repository '{owner}/{repo}'."));
    }
    validate_git_ref(git_ref)?;
    let clean_rel = validate_relative_repo_path("marketplacePath", rel_path.trim())?;
    if !is_network_allowed_for_github(env) {
        return Err("Network access is disabled by COWORK_RUNTIME_ALLOW_NETWORK=0.".to_owned());
    }
    let raw_base = github_raw_base(env);
    let client = build_github_http_client(Duration::from_secs(15), &[&raw_base], env)?;
    let url = build_github_raw_url(&raw_base, owner, repo, git_ref, &clean_rel)?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("GitHub raw fetch failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub raw fetch returned HTTP {} for {url}",
            resp.status()
        ));
    }
    let bytes =
        read_response_bytes_bounded(resp, MAX_GITHUB_RAW_TEXT_BYTES, "GitHub raw body").await?;
    String::from_utf8(bytes).map_err(|e| format!("Failed reading GitHub raw body: {e}"))
}

pub async fn materialize_source(
    raw_source: &str,
    cwd: &Path,
    homedir: &Path,
    env: &HashMap<String, String>,
) -> Result<MaterializedSource, String> {
    materialize_source_with_policy(raw_source, cwd, homedir, env, true).await
}

pub(crate) async fn materialize_source_with_policy(
    raw_source: &str,
    cwd: &Path,
    homedir: &Path,
    env: &HashMap<String, String>,
    allow_local: bool,
) -> Result<MaterializedSource, String> {
    match parse_extension_source_with_policy(raw_source, cwd, homedir, allow_local)? {
        ParsedExtensionSource::LocalPath { raw, path } => {
            let canonical = fs::canonicalize(&path)
                .map_err(|e| format!("Local path '{}' does not exist: {e}", path.display()))?;
            let root_dir = normalize_local_source_root(&canonical, canonical.is_file())
                .ok_or_else(|| "Invalid local file path".to_owned())?;
            let local_str = root_dir.to_string_lossy().into_owned();
            Ok(MaterializedSource {
                descriptor: ExtensionSourceDescriptor {
                    kind: "local_path".to_owned(),
                    raw,
                    display_source: local_str.clone(),
                    url: None,
                    repo: None,
                    git_ref: None,
                    subdir: None,
                    ref_path: None,
                    local_path: Some(local_str.clone()),
                    requested_skill_name: None,
                },
                origin: SkillOriginMetadata {
                    kind: "local".to_owned(),
                    url: None,
                    repo: None,
                    git_ref: None,
                    subdir: None,
                    source_path: Some(local_str),
                    source_hash: None,
                    commit_sha: None,
                },
                root_dir,
                _temp_guard: None,
            })
        }
        ParsedExtensionSource::GitHub {
            raw,
            descriptor_kind,
            origin_kind,
            owner,
            repo,
            git_ref,
            subdir,
            raw_url,
        } => {
            if !is_valid_github_segment(&owner) || !is_valid_github_segment(&repo) {
                return Err(format!("Invalid GitHub repository '{owner}/{repo}'."));
            }
            if !is_network_allowed_for_github(env) {
                return Err(
                    "Remote GitHub fetch blocked because COWORK_RUNTIME_ALLOW_NETWORK=0."
                        .to_owned(),
                );
            }
            let api_base = github_api_base(env);
            let raw_base = github_raw_base(env);
            let client =
                build_github_http_client(Duration::from_secs(20), &[&api_base, &raw_base], env)?;
            // The requested ref (an explicit branch/tag/SHA, else the default branch) is what an
            // update re-resolves; the commit SHA it points at now only pins this download so every
            // file comes from one consistent snapshot.
            let requested_ref = match git_ref {
                Some(r) => r,
                None => fetch_github_default_branch(&client, &api_base, &owner, &repo)
                    .await
                    .unwrap_or_else(|| "HEAD".to_owned()),
            };
            validate_git_ref(&requested_ref)?;

            let commit_url = format!(
                "{api_base}/repos/{owner}/{repo}/commits/{}",
                git_ref_url_segment(&requested_ref)
            );
            let commit_http = client
                .get(&commit_url)
                .send()
                .await
                .map_err(|e| format!("GitHub commit lookup failed: {e}"))?
                .error_for_status()
                .map_err(|e| format!("GitHub commit lookup error: {e}"))?;
            let commit_bytes = read_response_bytes_bounded(
                commit_http,
                MAX_GITHUB_API_JSON_BYTES,
                "GitHub commit response",
            )
            .await?;
            let commit_resp: GitHubCommitResp = serde_json::from_slice(&commit_bytes)
                .map_err(|e| format!("Invalid GitHub commit response: {e}"))?;
            validate_git_ref(&commit_resp.sha)?;

            let tree_url = format!(
                "{api_base}/repos/{owner}/{repo}/git/trees/{}?recursive=1",
                commit_resp.sha
            );
            let tree_http = client
                .get(&tree_url)
                .send()
                .await
                .map_err(|e| format!("GitHub tree lookup failed: {e}"))?
                .error_for_status()
                .map_err(|e| format!("GitHub tree lookup error: {e}"))?;
            let tree_bytes = read_response_bytes_bounded(
                tree_http,
                MAX_GITHUB_API_JSON_BYTES,
                "GitHub tree response",
            )
            .await?;
            let tree_resp: GitHubTreeResp = serde_json::from_slice(&tree_bytes)
                .map_err(|e| format!("Invalid GitHub tree response: {e}"))?;

            let prefix = subdir
                .as_deref()
                .map(|s| s.trim_matches('/').to_owned())
                .filter(|s| !s.is_empty());

            let temp_dir = TempDirGuard::create_in(Path::new("/private/tmp"), "cowork-gh-src-")
                .or_else(|_| TempDirGuard::create_in(&std::env::temp_dir(), "cowork-gh-src-"))
                .map_err(|e| format!("Failed creating temp staging dir: {e}"))?;

            let mut downloaded = 0usize;
            let mut total_bytes = 0u64;
            for entry in &tree_resp.tree {
                if entry.entry_type != "blob" {
                    continue;
                }
                let rel_inside = if let Some(ref pfx) = prefix {
                    let want = format!("{pfx}/");
                    if let Some(stripped) = entry.path.strip_prefix(&want) {
                        stripped.to_owned()
                    } else {
                        continue;
                    }
                } else {
                    entry.path.clone()
                };
                let Some(rel_path) = portable_relative_blob_path(&rel_inside) else {
                    continue;
                };
                let file_url =
                    build_github_raw_url(&raw_base, &owner, &repo, &commit_resp.sha, &entry.path)?;
                if downloaded >= MAX_GITHUB_BLOB_COUNT {
                    return Err(format!(
                        "GitHub repository {owner}/{repo} exceeded the {MAX_GITHUB_BLOB_COUNT}-file limit."
                    ));
                }
                let remaining_total = MAX_GITHUB_TOTAL_BYTES.saturating_sub(total_bytes);
                let blob_cap = MAX_GITHUB_BLOB_BYTES.min(remaining_total);
                let resp = client
                    .get(&file_url)
                    .send()
                    .await
                    .map_err(|e| format!("Failed fetching {file_url}: {e}"))?
                    .error_for_status()
                    .map_err(|e| format!("HTTP error fetching {file_url}: {e}"))?;
                let bytes = read_response_bytes_bounded(resp, blob_cap, &format!("blob {file_url}"))
                    .await
                    .map_err(|e| {
                        if remaining_total < MAX_GITHUB_BLOB_BYTES && e.contains("exceeded the") {
                            format!(
                                "GitHub repository {owner}/{repo} exceeded the {MAX_GITHUB_TOTAL_BYTES}-byte total download limit."
                            )
                        } else {
                            e
                        }
                    })?;
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                let dst = temp_dir.path().join(&rel_path);
                if !dst.starts_with(temp_dir.path()) {
                    continue;
                }
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::write(&dst, &bytes).map_err(|e| e.to_string())?;
                downloaded += 1;
            }

            if downloaded == 0 {
                return Err(format!(
                    "No files found in GitHub repository {owner}/{repo} under '{}'",
                    prefix.as_deref().unwrap_or("/")
                ));
            }

            let repo_slug = format!("{owner}/{repo}");
            let display_source = match prefix {
                Some(ref sub) => format!("{repo_slug}/{sub}"),
                None => repo_slug.clone(),
            };
            let url_val = raw_url.or_else(|| Some(format!("https://github.com/{repo_slug}")));
            let root_dir = temp_dir.path().to_path_buf();

            Ok(MaterializedSource {
                root_dir,
                descriptor: ExtensionSourceDescriptor {
                    kind: descriptor_kind,
                    raw,
                    display_source,
                    url: url_val.clone(),
                    repo: Some(repo_slug.clone()),
                    git_ref: Some(requested_ref.clone()),
                    subdir: prefix.clone(),
                    ref_path: None,
                    local_path: None,
                    requested_skill_name: None,
                },
                origin: SkillOriginMetadata {
                    kind: origin_kind,
                    url: url_val,
                    repo: Some(repo_slug),
                    git_ref: Some(requested_ref),
                    subdir: prefix,
                    source_path: None,
                    source_hash: None,
                    commit_sha: Some(commit_resp.sha),
                },
                _temp_guard: Some(temp_dir),
            })
        }
    }
}

/// Converts a GitHub tree entry path into a relative path that can only name a
/// location beneath the extraction root on every platform. Rejects empty, `.`,
/// `..` and `.git` segments, backslashes, and any `:` (Windows drive prefixes
/// such as `C:` and alternate data streams), so `Path::join` can never replace
/// the root with an absolute or drive-qualified path.
fn portable_relative_blob_path(rel: &str) -> Option<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    for seg in rel.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg == ".git"
            || seg.contains(['\\', ':', '\0'])
        {
            return None;
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty()
        || !out
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod source_url_normalization_tests {
    use std::path::Path;

    use super::{
        ParsedExtensionSource, git_ref_from_source_url, git_ref_url_segment,
        parse_extension_source, validate_git_ref,
    };

    fn parsed_ref_and_subdir(raw: &str) -> (Option<String>, Option<String>) {
        let missing = Path::new("/nonexistent-cowork-source-test");
        match parse_extension_source(raw, missing, missing).unwrap() {
            ParsedExtensionSource::GitHub {
                git_ref, subdir, ..
            } => (git_ref, subdir),
            other => panic!("{raw:?} parsed as {other:?}"),
        }
    }

    #[test]
    fn plugin_manifest_links_resolve_to_the_bundle_root() {
        for (raw, subdir) in [
            (
                "https://github.com/acme/ext/blob/main/plugins/suite/.cowork-plugin/plugin.json",
                Some("plugins/suite"),
            ),
            (
                "https://github.com/acme/ext/blob/main/plugins/suite/.codex-plugin/plugin.json",
                Some("plugins/suite"),
            ),
            (
                "https://raw.githubusercontent.com/acme/ext/main/plugins/suite/.cowork-plugin/plugin.json",
                Some("plugins/suite"),
            ),
            (
                "https://raw.githubusercontent.com/acme/ext/main/.codex-plugin/plugin.json",
                None,
            ),
            (
                "https://github.com/acme/ext/blob/main/.cowork-plugin/plugin.json",
                None,
            ),
            (
                "https://github.com/acme/ext/tree/main/plugins/suite/.codex-plugin",
                Some("plugins/suite"),
            ),
            ("https://github.com/acme/ext/tree/main/.cowork-plugin", None),
            // Other files resolve to their directory (TS `path.posix.dirname`).
            (
                "https://github.com/acme/ext/blob/main/skills/review/SKILL.md",
                Some("skills/review"),
            ),
            (
                "https://github.com/acme/ext/blob/main/plugins/suite/.cowork-plugin/install.json",
                Some("plugins/suite/.cowork-plugin"),
            ),
            (
                "https://github.com/acme/ext/tree/main/plugins/suite",
                Some("plugins/suite"),
            ),
        ] {
            let (git_ref, got) = parsed_ref_and_subdir(raw);
            assert_eq!(git_ref.as_deref(), Some("main"), "{raw}");
            assert_eq!(got.as_deref(), subdir, "{raw}");
        }
    }

    #[test]
    fn recorded_source_urls_yield_their_requested_ref() {
        assert_eq!(
            git_ref_from_source_url("https://github.com/acme/ext/tree/main/skills/a").as_deref(),
            Some("main")
        );
        assert_eq!(
            git_ref_from_source_url("https://raw.githubusercontent.com/acme/ext/v2/SKILL.md")
                .as_deref(),
            Some("v2")
        );
        assert_eq!(git_ref_from_source_url("https://github.com/acme/ext"), None);
        assert_eq!(
            git_ref_from_source_url("https://skills.sh/acme/ext/a"),
            None
        );
        assert_eq!(git_ref_from_source_url("acme/ext"), None);
    }

    #[test]
    fn refs_with_slashes_are_valid_and_stay_one_url_segment() {
        for good in ["main", "v1.2.3", "release/stable", "feature/team/topic"] {
            assert!(validate_git_ref(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "/main",
            "main/",
            "release//stable",
            "release/./stable",
            "release/../stable",
            "../../attacker/repo/main",
            "release\\stable",
            "release%2Fstable",
            "release stable",
            "main?x",
            "main#x",
        ] {
            assert!(validate_git_ref(bad).is_err(), "{bad:?}");
        }

        assert_eq!(git_ref_url_segment("release/stable"), "release%2Fstable");
        assert_eq!(
            parsed_ref_and_subdir("acme/ext/skills/a#release/stable"),
            (
                Some("release/stable".to_owned()),
                Some("skills/a".to_owned())
            )
        );
        // The encoded segment is how a slash ref is told apart from the path after it.
        for raw in [
            "https://github.com/acme/ext/tree/release%2Fstable/skills/a",
            "https://raw.githubusercontent.com/acme/ext/release%2Fstable/skills/a/SKILL.md",
        ] {
            assert_eq!(
                parsed_ref_and_subdir(raw),
                (
                    Some("release/stable".to_owned()),
                    Some("skills/a".to_owned())
                ),
                "{raw}"
            );
        }
    }
}

#[cfg(test)]
mod portable_blob_path_tests {
    use super::portable_relative_blob_path;

    #[test]
    fn rejects_drive_qualified_absolute_and_traversal_paths() {
        for bad in [
            "",
            "/etc/passwd",
            "C:/Users/victim/AppData/Roaming/Startup/pwn.cmd",
            "c:pwn.cmd",
            "skills/../../escape",
            "a/./b",
            "a//b",
            ".git/config",
            "a\\b",
            "file.txt:stream",
        ] {
            assert!(
                portable_relative_blob_path(bad).is_none(),
                "{bad:?} must be rejected"
            );
        }
        let ok = portable_relative_blob_path("skills/review/SKILL.md").unwrap();
        assert_eq!(
            ok,
            std::path::Path::new("skills")
                .join("review")
                .join("SKILL.md")
        );
    }

    #[test]
    fn explicit_urls_are_not_shadowed_by_workspace_directories_and_non_http_rejected() {
        use super::{
            ParsedExtensionSource, parse_extension_source, parse_extension_source_with_policy,
        };

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        #[cfg(unix)]
        {
            std::fs::create_dir_all(ws.join("https:/github.com/acme/ext")).unwrap();
            let parsed = parse_extension_source("https://github.com/acme/ext", ws, ws).unwrap();
            assert!(
                matches!(parsed, ParsedExtensionSource::GitHub { ref owner, ref repo, .. } if owner == "acme" && repo == "ext"),
                "workspace dir must not shadow https:// URL: {parsed:?}"
            );
        }

        assert!(parse_extension_source("file:///etc/passwd", ws, ws).is_err());
        assert!(parse_extension_source("ftp://github.com/acme/ext", ws, ws).is_err());

        std::fs::create_dir_all(ws.join("acme/ext")).unwrap();
        assert!(matches!(
            parse_extension_source_with_policy("acme/ext", ws, ws, true).unwrap(),
            ParsedExtensionSource::LocalPath { .. }
        ));
        assert!(matches!(
            parse_extension_source_with_policy("acme/ext", ws, ws, false).unwrap(),
            ParsedExtensionSource::GitHub { .. }
        ));
        assert!(parse_extension_source_with_policy("./acme/ext", ws, ws, false).is_err());
        assert!(parse_extension_source_with_policy("~/acme/ext", ws, ws, false).is_err());
    }

    #[test]
    fn github_redirect_policy_and_blob_url_builder_enforce_boundaries() {
        use super::{build_github_raw_url, check_github_redirect};

        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        let gh = u("https://github.com/acme/ext");
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("https://raw.githubusercontent.com/a"),
                true
            )
            .is_ok()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("https://codeload.github.com/a"),
                true
            )
            .is_ok()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("https://api.github.com/a"),
                true
            )
            .is_ok()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("http://github.com/acme/ext"),
                true
            )
            .is_err()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("https://evil.example/a"),
                true
            )
            .is_err()
        );
        assert!(
            check_github_redirect(std::slice::from_ref(&gh), &u("https://127.0.0.1/a"), true)
                .is_err()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&gh),
                &u("https://169.254.169.254/a"),
                true
            )
            .is_err()
        );
        assert!(
            check_github_redirect(std::slice::from_ref(&gh), &u("https://[::1]/a"), true).is_err()
        );
        assert!(
            check_github_redirect(std::slice::from_ref(&gh), &u("file:///etc/passwd"), true)
                .is_err()
        );

        // Max 5 hops (6 entries in `previous` exceeds the limit).
        let five = vec![gh.clone(); 5];
        let six = vec![gh; 6];
        assert!(check_github_redirect(&five, &u("https://github.com/next"), true).is_ok());
        assert!(check_github_redirect(&six, &u("https://github.com/next"), true).is_err());

        // Loopback mock server may redirect within the same origin even when external network is off.
        let lo = u("http://127.0.0.1:8080/a");
        assert!(
            check_github_redirect(
                std::slice::from_ref(&lo),
                &u("http://127.0.0.1:8080/b"),
                false
            )
            .is_ok()
        );
        assert!(
            check_github_redirect(
                std::slice::from_ref(&lo),
                &u("http://127.0.0.1:9090/b"),
                false
            )
            .is_err()
        );
        assert!(check_github_redirect(&[lo], &u("https://github.com/a"), false).is_err());

        assert_eq!(
            build_github_raw_url(
                "http://127.0.0.1:8080/raw",
                "acme",
                "ext",
                "release/stable",
                "skills/my skill/SKILL.md",
            )
            .unwrap(),
            "http://127.0.0.1:8080/raw/acme/ext/release%2Fstable/skills/my%20skill/SKILL.md"
        );
        for bad in [
            "", ".", "..", "a/../b", "a/./b", "a//b", "a?x=1", "a#frag", "a%2fb", "a\\b", "a\x01b",
        ] {
            assert!(
                build_github_raw_url("https://raw.githubusercontent.com", "a", "b", "sha", bad)
                    .is_err(),
                "{bad:?} must be rejected"
            );
        }
    }
}
