//! In-process `glob` and `grep`, matching the TS tools on `origin/main`
//! (`src/tools/glob.ts`, `src/tools/grep.ts`).
//!
//! * `glob` follows fast-glob with `dot: false`, `braceExpansion: false`,
//!   `followSymbolicLinks: false` and no ignore files: wildcards never match a dot-prefixed
//!   name unless the pattern segment itself starts with `.`, `.gitignore` is not consulted,
//!   `*.ts` only matches at the search root, and results are paths relative to the search
//!   directory, newest first, capped at `maxResults` (default 2000, max 10000).
//! * `grep` follows ripgrep's defaults as the TS tool invoked it (`rg --line-number [-i]
//!   [-C n] [--glob fileGlob] -- pattern <absolute path>`): hidden files are skipped,
//!   `.gitignore` (inside a git repository), `.ignore` and `.rgignore` are respected,
//!   `fileGlob` is an rg `--glob` (an override: a file or directory it matches is searched even
//!   when hidden or ignored, everything else keeps the normal rules), output paths are
//!   absolute, a single explicit file is printed without a filename, and there is no match cap
//!   beyond the 10MB output buffer. The timeout (default 300s, max 600s) covers the whole
//!   search, including reads inside one large file. Beyond rg, an explicit Office or PDF file
//!   has its extracted text searched, and folder searches count the ones they skip.
//!
//! Every searched file is checked and opened in one step ([`open_search_file`]): the read
//! check runs on the walked path, the open refuses a final-component symlink (`O_NOFOLLOW`),
//! the handle must be a regular file, and the handle's real path is re-checked. The search
//! then reads from that handle, never from the path, so a file swapped for a symlink to a
//! credential between the walk and the read is not opened.

use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use regex::Regex;
use regex::bytes::{Regex as BytesRegex, RegexBuilder as BytesRegexBuilder};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::context::{
    BuiltinTool, InternedToolSchema, PathFlavor, ToolError, ToolExecutionContext,
    ToolExecutionPolicy, ToolOutput, ToolResult, assert_read_path_allowed,
    create_read_path_checker, lexical_tool_path,
};
use crate::document_text::{DocumentKind, stream_document_text};
use crate::fs_tools::CheckedOpenError;
use crate::office_tools::file_text;

/// TS `glob` `maxResults` default (`.default(2000)`).
const DEFAULT_GLOB_MAX_RESULTS: u64 = 2000;
/// TS `glob` `maxResults` maximum (`.max(10000)`).
const MAX_GLOB_MAX_RESULTS: u64 = 10_000;
/// TS `grep` `DEFAULT_TIMEOUT_SECONDS`.
const DEFAULT_GREP_TIMEOUT_SECS: u64 = 300;
/// TS `grep` `MAX_TIMEOUT_SECONDS`.
const MAX_GREP_TIMEOUT_SECS: u64 = 600;
/// TS `grep` `contextLines` maximum (`.max(50)`).
const MAX_GREP_CONTEXT_LINES: u64 = 50;
/// TS `grep` ran rg with `maxBuffer: 1024 * 1024 * 10`; past it the run failed.
const GREP_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 10;
/// Read buffer size for in-process grep (matches ripgrep/grep-searcher's 64 KiB default).
const GREP_READ_BUFFER_BYTES: usize = 64 * 1024;
/// Compiled-regex and lazy-DFA cache limits ripgrep's matcher used; the `regex` defaults (10 MB
/// and 2 MB) refuse or slow down large patterns it accepted.
const GREP_REGEX_SIZE_LIMIT: usize = 100 << 20;
const GREP_REGEX_DFA_SIZE_LIMIT: usize = 1000 << 20;

// ---------------------------------------------------------------------------------------------
// Checked, no-follow open (swap point for fs_tools' `open_read_checked`)
// ---------------------------------------------------------------------------------------------

/// Opens a file the search walk produced, checking and opening in one step.
///
/// * `checker` must allow `path` (the walked spelling, so lexical credential denies apply);
/// * the open, regular-file check, real-path re-check and blocking-mode restore are
///   [`crate::fs_tools::open_checked_with`], the same core as the `read` tool's
///   `open_read_checked`: the final component is opened without following a symlink
///   (`O_NOFOLLOW | O_NONBLOCK` on Unix, `FILE_FLAG_OPEN_REPARSE_POINT` on Windows), the handle
///   must be a regular file, its real path must also pass `checker` (catching a swapped
///   intermediate directory), an undeterminable real path fails closed, and `O_NONBLOCK` is
///   cleared before the search reads the handle.
pub(crate) fn open_search_file(path: &Path, checker: &dyn Fn(&Path) -> bool) -> io::Result<File> {
    let denied = |p: &Path| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("read access denied: {}", p.display()),
        )
    };
    if !checker(path) {
        return Err(denied(path));
    }
    let verify_real = |real: &Path| -> ToolResult<()> {
        if real == path || checker(real) {
            Ok(())
        } else {
            Err(ToolError::PathDenied(real.display().to_string()))
        }
    };
    crate::fs_tools::open_checked_with(path, &verify_real).map_err(|err| match err {
        CheckedOpenError::Open(err) | CheckedOpenError::Stat(err) => err,
        CheckedOpenError::NotRegular => io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a regular file: {}", path.display()),
        ),
        CheckedOpenError::RealPath(err) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "could not verify the real path of {}: {err}",
                path.display()
            ),
        ),
        CheckedOpenError::Denied(ToolError::PathDenied(real)) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("read access denied: {real}"),
        ),
        CheckedOpenError::Denied(_) => denied(path),
    })
}

fn is_cancelled(cancel_rx: Option<&watch::Receiver<bool>>) -> bool {
    cancel_rx.is_some_and(|rx| *rx.borrow())
}

// ---------------------------------------------------------------------------------------------
// glob (fast-glob semantics)
// ---------------------------------------------------------------------------------------------

/// TS `assertSafeGlobPattern`: patterns stay relative to the search directory.
fn validate_glob_pattern(pattern: &str) -> ToolResult<()> {
    if pattern.trim().is_empty() {
        return Err(ToolError::InvalidArguments(
            "pattern must not be empty".to_owned(),
        ));
    }
    let body = pattern.strip_prefix('!').unwrap_or(pattern);
    let bytes = body.as_bytes();
    let drive_qualified = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    if body.starts_with('/') || drive_qualified {
        return Err(ToolError::InvalidArguments(
            "glob blocked: pattern must be relative to cwd".to_owned(),
        ));
    }
    if Path::new(body)
        .components()
        .any(|comp| matches!(comp, Component::ParentDir))
    {
        return Err(ToolError::PathDenied(
            "glob blocked: pattern cannot escape cwd".to_owned(),
        ));
    }
    Ok(())
}

/// `X:` followed by `seps` (a drive-qualified path, never the drive-relative `X:foo`).
fn starts_with_drive_root(bytes: &[u8], seps: &[u8]) -> bool {
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && seps.contains(&bytes[2])
}

/// TS `isWin32ShapedPattern`: drive-qualified (`C:\`, `C:/`) or UNC (`\\server`), ignoring a
/// leading `!`.
fn is_win32_shaped_pattern(pattern: &str) -> bool {
    let body = pattern.strip_prefix('!').unwrap_or(pattern).as_bytes();
    starts_with_drive_root(body, b"\\/")
        || (body.len() >= 3 && body[0] == b'\\' && body[1] == b'\\' && !b"\\/".contains(&body[2]))
}

/// TS `normalizeGlobPattern`: rewrites `\` to `/` only on Windows (where `\` is always a
/// separator, never an escape) or when the pattern itself is Windows-shaped (drive-qualified
/// or UNC). On POSIX, plain patterns keep fast-glob escapes such as `\*` intact.
///
/// `flavor` is a parameter (production passes [`PathFlavor::host`]) so both behaviors are
/// testable on every host.
pub fn normalize_glob_pattern(pattern: &str, flavor: PathFlavor) -> Cow<'_, str> {
    if flavor == PathFlavor::Windows || is_win32_shaped_pattern(pattern) {
        Cow::Owned(pattern.replace('\\', "/"))
    } else {
        Cow::Borrowed(pattern)
    }
}

/// TS `splitAbsoluteGlob`: an absolute pattern becomes a search root (its static prefix up to
/// the last `/` before the first `*?[{`) plus a relative rest pattern. Drive roots stay
/// drive-QUALIFIED (`C:/`, never drive-relative `C:`) and UNC roots (`//server/share`) are
/// preserved. Relative and negated patterns return `None`. The pattern is first passed
/// through [`normalize_glob_pattern`], so the result always uses `/` separators.
pub fn split_absolute_glob(pattern: &str, flavor: PathFlavor) -> Option<(String, String)> {
    let normalized = normalize_glob_pattern(pattern, flavor);
    let bytes = normalized.as_bytes();
    let drive_qualified = starts_with_drive_root(bytes, b"/");
    let unc = bytes.len() >= 3 && bytes[0] == b'/' && bytes[1] == b'/' && bytes[2] != b'/';
    let posix_rooted = normalized.starts_with('/') && !unc;
    if !drive_qualified && !unc && !posix_rooted {
        return None;
    }
    let first_magic = normalized.find(['*', '?', '[', '{']);
    let static_prefix = first_magic.map_or(&*normalized, |idx| &normalized[..idx]);
    let last_slash = static_prefix.rfind('/')?;
    let mut root = normalized[..last_slash].to_owned();
    let rest = normalized[last_slash + 1..].to_owned();
    if root.is_empty() {
        root.push('/');
    }
    let root_bytes = root.as_bytes();
    if root_bytes.len() == 2 && root_bytes[0].is_ascii_alphabetic() && root_bytes[1] == b':' {
        root.push('/');
    }
    Some((root, rest))
}

#[derive(Debug)]
enum GlobSegment {
    /// `**`: zero or more path segments, none starting with `.`.
    Globstar,
    /// One path segment. `explicit_dot` is true when the pattern segment starts with a
    /// literal `.`, the only way (with `dot: false`) to match a dot-prefixed name.
    Part { regex: Regex, explicit_dot: bool },
}

/// A fast-glob/picomatch pattern compiled per path segment, evaluated as an NFA over the
/// directory walk so directories that cannot match are never entered.
#[derive(Debug)]
pub(crate) struct FastGlob {
    segments: Vec<GlobSegment>,
    /// A trailing `/` only matches directories; fast-glob's `onlyFiles` then yields nothing.
    matches_nothing: bool,
}

impl FastGlob {
    pub(crate) fn new(pattern: &str) -> Result<Self, String> {
        // A lone negative pattern selects nothing in fast-glob.
        if pattern.starts_with('!') && !pattern.starts_with("!(") {
            return Ok(Self {
                segments: Vec::new(),
                matches_nothing: true,
            });
        }
        let mut body = pattern;
        while let Some(rest) = body.strip_prefix("./") {
            body = rest;
        }
        let matches_nothing = body.ends_with('/');
        let mut segments = Vec::new();
        for raw in body.split('/').filter(|s| !s.is_empty() && *s != ".") {
            if raw == "**" {
                if !matches!(segments.last(), Some(GlobSegment::Globstar)) {
                    segments.push(GlobSegment::Globstar);
                }
                continue;
            }
            let source = format!("^(?:{})$", translate_glob_segment(raw));
            let regex = Regex::new(&source).map_err(|e| format!("Invalid glob pattern: {e}"))?;
            segments.push(GlobSegment::Part {
                regex,
                explicit_dot: raw.starts_with('.'),
            });
        }
        if segments.is_empty() {
            return Ok(Self {
                segments,
                matches_nothing: true,
            });
        }
        Ok(Self {
            segments,
            matches_nothing,
        })
    }

    fn closure(&self, mut states: Vec<usize>) -> Vec<usize> {
        let mut idx = 0;
        while idx < states.len() {
            let state = states[idx];
            if matches!(self.segments.get(state), Some(GlobSegment::Globstar))
                && !states.contains(&(state + 1))
            {
                states.push(state + 1);
            }
            idx += 1;
        }
        states.sort_unstable();
        states.dedup();
        states
    }

    pub(crate) fn start(&self) -> Vec<usize> {
        if self.matches_nothing {
            return Vec::new();
        }
        self.closure(vec![0])
    }

    pub(crate) fn step(&self, states: &[usize], name: &str) -> Vec<usize> {
        let dotted = name.starts_with('.');
        let mut next = Vec::new();
        for &state in states {
            let advanced = match self.segments.get(state) {
                Some(GlobSegment::Globstar) if !dotted => Some(state),
                Some(GlobSegment::Part {
                    regex,
                    explicit_dot,
                }) if (!dotted || *explicit_dot) && regex.is_match(name) => Some(state + 1),
                _ => None,
            };
            next.extend(advanced);
        }
        self.closure(next)
    }

    pub(crate) fn accepts(&self, states: &[usize]) -> bool {
        states.contains(&self.segments.len())
    }

    pub(crate) fn can_descend(&self, states: &[usize]) -> bool {
        states.iter().any(|&s| s < self.segments.len())
    }

    /// Whether `rel` (a `/`-separated path relative to the search root) is a file match.
    #[cfg(test)]
    pub(crate) fn is_match(&self, rel: &str) -> bool {
        let mut states = self.start();
        for name in rel.split('/') {
            states = self.step(&states, name);
        }
        self.accepts(&states)
    }
}

/// Translates one glob segment (no `/`) to a regex body, with picomatch syntax: `*`, `?`,
/// `[...]`/`[!...]` classes (POSIX `[:class:]` included), `\` escapes and the `@( )`,
/// `*( )`, `+( )`, `?( )` extglobs. Braces are literal (`braceExpansion: false`). The
/// negated `!( )` extglob has no regex equivalent here and is matched literally.
fn translate_glob_segment(segment: &str) -> String {
    let chars: Vec<char> = segment.chars().collect();
    let mut out = String::new();
    // Closing suffix for each open extglob group.
    let mut groups: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\\' => {
                if let Some(escaped) = next {
                    out.push_str(&regex::escape(&escaped.to_string()));
                    i += 2;
                } else {
                    out.push_str(r"\\");
                    i += 1;
                }
                continue;
            }
            '*' | '?' | '+' | '@' if next == Some('(') => {
                groups.push(match c {
                    '*' => ")*",
                    '?' => ")?",
                    '+' => ")+",
                    _ => ")",
                });
                out.push_str("(?:");
                i += 2;
                continue;
            }
            '*' => {
                out.push_str(".*");
                while chars.get(i + 1) == Some(&'*') {
                    i += 1;
                }
            }
            '?' => out.push('.'),
            '|' if !groups.is_empty() => out.push('|'),
            ')' if !groups.is_empty() => {
                out.push_str(groups.pop().unwrap_or(")"));
            }
            '[' => {
                if let Some((class, consumed)) = translate_bracket(&chars[i..]) {
                    out.push_str(&class);
                    i += consumed;
                    continue;
                }
                out.push_str(r"\[");
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
        i += 1;
    }
    // Unclosed extglob groups: close them so the regex still compiles.
    while let Some(suffix) = groups.pop() {
        out.push_str(suffix);
    }
    out
}

/// Translates a `[...]` bracket expression starting at `chars[0] == '['`. Returns the regex
/// class and the number of chars consumed, or `None` when there is no closing `]`.
fn translate_bracket(chars: &[char]) -> Option<(String, usize)> {
    let mut i = 1;
    let mut out = String::from("[");
    if matches!(chars.get(i), Some('!' | '^')) {
        out.push('^');
        i += 1;
    }
    let body_start = i;
    loop {
        let c = *chars.get(i)?;
        if c == ']' && i > body_start {
            out.push(']');
            return Some((out, i + 1));
        }
        if c == '[' && chars.get(i + 1) == Some(&':') {
            let rest: String = chars[i..].iter().collect();
            if let Some(end) = rest.find(":]") {
                out.push_str(&rest[..end + 2]);
                i += rest[..end + 2].chars().count();
                continue;
            }
        }
        if c == '\\' {
            let escaped = *chars.get(i + 1)?;
            out.push('\\');
            out.push(escaped);
            i += 2;
            continue;
        }
        let is_range = c == '-' && i > body_start && chars.get(i + 1).is_some_and(|n| *n != ']');
        if is_range {
            out.push('-');
        } else if matches!(c, '[' | ']' | '\\' | '^' | '&' | '~' | '-') {
            out.push('\\');
            out.push(c);
        } else {
            out.push(c);
        }
        i += 1;
    }
}

/// Walks `root` (never following symlinks), returning `(mtime, path relative to root)` for
/// every regular file the pattern matches and `checker` allows.
fn collect_glob_matches(
    root: &Path,
    glob: &FastGlob,
    max_results: usize,
    checker: &dyn Fn(&Path) -> bool,
    cancel_rx: Option<&watch::Receiver<bool>>,
) -> ToolResult<(Vec<(SystemTime, String)>, usize)> {
    let mut files: Vec<(SystemTime, String)> = Vec::new();
    let mut seen = 0usize;
    let start = glob.start();
    if !glob.can_descend(&start) {
        return Ok((files, seen));
    }
    let mut stack: Vec<(PathBuf, String, Vec<usize>)> =
        vec![(root.to_path_buf(), String::new(), start)];
    while let Some((dir, rel_dir, states)) = stack.pop() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir {
            if is_cancelled(cancel_rx) {
                return Err(ToolError::Execution("Cancelled by user".to_owned()));
            }
            let Ok(entry) = item else { continue };
            // `DirEntry::file_type` does not follow symlinks: a symlinked file or directory
            // is neither listed nor traversed (`followSymbolicLinks: false`, `onlyFiles`).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name_os = entry.file_name();
            let name = name_os.to_string_lossy();
            let next = glob.step(&states, &name);
            if next.is_empty() {
                continue;
            }
            let rel = if rel_dir.is_empty() {
                name.into_owned()
            } else {
                format!("{rel_dir}/{name}")
            };
            if file_type.is_dir() {
                if glob.can_descend(&next) {
                    stack.push((entry.path(), rel, next));
                }
            } else if file_type.is_file() && glob.accepts(&next) {
                let path = entry.path();
                if !checker(&path) {
                    continue;
                }
                let mtime = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                seen += 1;
                files.push((mtime, rel));
                // TS `keepNewestCandidate`: bound memory to 2x the cap.
                if files.len() > max_results.saturating_mul(2) {
                    sort_newest_first(&mut files);
                    files.truncate(max_results);
                }
            }
        }
    }
    Ok((files, seen))
}

fn sort_newest_first(files: &mut [(SystemTime, String)]) {
    files.sort_by(|a, b| Reverse(a.0).cmp(&Reverse(b.0)).then_with(|| a.1.cmp(&b.1)));
}

fn interned_glob_schema() -> &'static InternedToolSchema {
    static SCHEMA: LazyLock<InternedToolSchema> = LazyLock::new(|| {
        InternedToolSchema::new(json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern to match (e.g. **/*.ts)"
                },
                "cwd": {
                    "type": "string",
                    "description": "Directory to search from (defaults to working directory)"
                },
                "maxResults": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_GLOB_MAX_RESULTS,
                    "default": DEFAULT_GLOB_MAX_RESULTS,
                    "description": "Maximum files to return"
                }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }))
    });
    &SCHEMA
}

fn interned_grep_schema() -> &'static InternedToolSchema {
    static SCHEMA: LazyLock<InternedToolSchema> = LazyLock::new(|| {
        InternedToolSchema::new(json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Regex pattern"
                },
                "path": {
                    "type": "string",
                    "description": "File or directory to search"
                },
                "fileGlob": {
                    "type": "string",
                    "description": "Glob to filter files (e.g. *.ts)"
                },
                "contextLines": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_GREP_CONTEXT_LINES,
                    "description": "Context lines around matches"
                },
                "caseSensitive": {
                    "type": "boolean",
                    "default": true
                },
                "timeoutSeconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_GREP_TIMEOUT_SECS,
                    "description": format!(
                        "Maximum time for the search in seconds. Defaults to {DEFAULT_GREP_TIMEOUT_SECS}s; max {MAX_GREP_TIMEOUT_SECS}s."
                    )
                }
            },
            "required": ["pattern"]
        }))
    });
    &SCHEMA
}

pub struct GlobTool;

#[async_trait]
impl BuiltinTool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "Find files matching a glob pattern. Returns paths sorted by modification time."
    }

    fn input_schema(&self) -> Value {
        interned_glob_schema().schema().clone()
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let args = interned_glob_schema().normalize_args(raw_args)?;
        let raw_pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("pattern is required".to_owned()))?;
        let max_results = args
            .get("maxResults")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_GLOB_MAX_RESULTS)
            .clamp(1, MAX_GLOB_MAX_RESULTS) as usize;

        let mut cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|p| !p.trim().is_empty())
            .map(str::to_owned);
        // TS: backslashes become `/` only on Windows or for Windows-shaped patterns; POSIX
        // fast-glob escapes like `\*` are preserved.
        let flavor = PathFlavor::host();
        let mut pattern = normalize_glob_pattern(raw_pattern, flavor).into_owned();
        if let Some((root, rest)) = split_absolute_glob(raw_pattern, flavor) {
            cwd = Some(root);
            pattern = rest;
        }
        validate_glob_pattern(&normalize_glob_pattern(&pattern, flavor))?;
        let glob = FastGlob::new(&pattern).map_err(|e| {
            ToolError::InvalidArguments(format!("Invalid glob pattern '{pattern}': {e}"))
        })?;

        let search_dir = match cwd {
            Some(p) => lexical_tool_path(&p, &ctx.working_directory)?,
            None => ctx.working_directory.clone(),
        };
        let root = assert_read_path_allowed(&search_dir, ctx)?;
        let checker = create_read_path_checker(ctx);
        let cancel_rx = ctx.cancel_rx.clone();

        tokio::task::spawn_blocking(move || -> ToolResult<ToolOutput> {
            if !root.is_dir() {
                return Err(ToolError::Execution(format!(
                    "glob cwd is not a directory: {}",
                    root.display()
                )));
            }
            let (mut files, seen) =
                collect_glob_matches(&root, &glob, max_results, &checker, cancel_rx.as_ref())?;
            sort_newest_first(&mut files);
            files.truncate(max_results);
            if files.is_empty() {
                return Ok(ToolOutput::Text("No files found.".to_owned()));
            }
            let listed = files
                .into_iter()
                .map(|(_, path)| path)
                .collect::<Vec<_>>()
                .join("\n");
            if seen > max_results {
                return Ok(ToolOutput::Text(format!(
                    "{listed}\n... truncated to {max_results} matches"
                )));
            }
            Ok(ToolOutput::Text(listed))
        })
        .await
        .map_err(|e| ToolError::Execution(format!("Glob task panicked: {e}")))?
    }
}

// ---------------------------------------------------------------------------------------------
// grep (ripgrep semantics)
// ---------------------------------------------------------------------------------------------

/// Why a grep run stopped early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrepStop {
    Timeout,
    Aborted,
}

/// Result of [`run_grep`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GrepOutcome {
    Output {
        /// rg-formatted stdout (empty when nothing matched).
        text: String,
        /// Office and PDF files in the searched folders, which are only searched one at a time.
        skipped_documents: usize,
    },
    /// The output passed [`GREP_MAX_OUTPUT_BYTES`].
    Overflow,
    Stopped(GrepStop),
}

fn build_grep_regex(pattern: &str, case_sensitive: bool) -> Result<BytesRegex, String> {
    let regex = BytesRegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(false)
        .size_limit(GREP_REGEX_SIZE_LIMIT)
        .dfa_size_limit(GREP_REGEX_DFA_SIZE_LIMIT)
        .build()
        .map_err(|e| e.to_string())?;
    if NewlineScan::requires_newline(pattern) {
        // ripgrep's wording. Lines are searched one at a time, so this could never match.
        return Err(r#"the literal "\n" is not allowed in a regex"#.to_owned());
    }
    Ok(regex)
}

/// What one piece of a pattern matches, as far as [`NewlineScan`] cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    /// A newline and nothing else.
    Newline,
    /// One character, which may be something other than a newline.
    Char,
    /// Anything else: an assertion, a sequence, a repetition, a capture.
    Other,
}

/// A piece of the pattern has to match a newline.
struct NewlineRequired;

/// Finds newlines a line-by-line search can never match, with ripgrep's rule: a newline is refused
/// (`a\nb`, `\n+`, `foo(\n|$)`) unless it is one choice of a set of single characters
/// (`[\n;]`, `\s`, `(\n|;)`), which then just never picks it. ripgrep also refuses a few of those
/// sets because of how it simplifies them (`\s|\n`); here they search for the other choices.
struct NewlineScan<'p> {
    pattern: &'p str,
    pos: usize,
    /// Inline flags in force, as pattern text (`(?x)(?-u)`).
    flags: String,
    /// Whether `x` is on: whitespace and `#` comments are not part of the pattern.
    verbose: bool,
}

impl<'p> NewlineScan<'p> {
    /// `pattern` must already compile: the scan relies on its syntax being valid.
    fn requires_newline(pattern: &'p str) -> bool {
        // Every way to spell a newline; most patterns stop here.
        if !["\n", r"\n", r"\x", r"\u", r"\U"]
            .iter()
            .any(|spelling| pattern.contains(spelling))
        {
            return false;
        }
        let mut scan = Self {
            pattern,
            pos: 0,
            flags: String::new(),
            verbose: false,
        };
        !matches!(scan.alternation(), Ok(Piece::Char | Piece::Other))
    }

    fn rest(&self) -> &'p str {
        &self.pattern[self.pos..]
    }

    /// Scans `a|b|...` up to the end of the enclosing group (its `)` is left) or pattern.
    fn alternation(&mut self) -> Result<Piece, NewlineRequired> {
        let mut choices = Vec::new();
        let mut sequence = Vec::new();
        loop {
            let next = self.rest().chars().next();
            if matches!(next, None | Some('|' | ')')) {
                choices.push(match sequence[..] {
                    [only] => only,
                    _ if sequence.contains(&Piece::Newline) => return Err(NewlineRequired),
                    _ => Piece::Other,
                });
                sequence.clear();
                if next != Some('|') {
                    break;
                }
                self.pos += 1;
                continue;
            }
            match next.unwrap_or_default() {
                '(' => sequence.extend(self.group()?),
                '[' => sequence.push(self.class()),
                '\\' => sequence.push(self.escape()),
                // The digits of `{2,3}` are then read as characters, which changes nothing: the
                // sequence already has more than one piece.
                '*' | '+' | '?' | '{' => {
                    self.pos += 1;
                    if sequence.pop() == Some(Piece::Newline) {
                        return Err(NewlineRequired);
                    }
                    sequence.push(Piece::Other);
                }
                '^' | '$' => {
                    self.pos += 1;
                    sequence.push(Piece::Other);
                }
                '#' if self.verbose => {
                    let comment = self.rest();
                    self.pos += comment.find('\n').map_or(comment.len(), |end| end + 1);
                }
                c => {
                    self.pos += c.len_utf8();
                    if !(self.verbose && c.is_whitespace()) {
                        sequence.push(if c == '\n' {
                            Piece::Newline
                        } else {
                            Piece::Char
                        });
                    }
                }
            }
        }
        if let [only] = choices[..] {
            return Ok(only);
        }
        if choices.contains(&Piece::Other) {
            return if choices.contains(&Piece::Newline) {
                Err(NewlineRequired)
            } else {
                Ok(Piece::Other)
            };
        }
        Ok(if choices.contains(&Piece::Char) {
            Piece::Char
        } else {
            Piece::Newline
        })
    }

    /// Scans `(...)`; `None` for a bare flag group such as `(?i)`, which matches nothing itself.
    fn group(&mut self) -> Result<Option<Piece>, NewlineRequired> {
        let outer = (self.flags.clone(), self.verbose);
        self.pos += 1;
        if self.verbose {
            self.pos += self.rest().len() - self.rest().trim_start().len();
        }
        let mut capture = true;
        if self.rest().starts_with("?P<") || self.rest().starts_with("?<") {
            self.pos += self.rest().find('>').map_or(0, |end| end + 1);
        } else if let Some(flags) = self.rest().strip_prefix('?') {
            let len = flags.find([':', ')']).unwrap_or(flags.len());
            let (flags, end) = (&flags[..len], flags[len..].chars().next());
            self.pos += 1 + len;
            if !flags.is_empty() {
                self.flags.push_str(&format!("(?{flags})"));
                if let Some(at) = flags.find('x') {
                    self.verbose = !flags[..at].contains('-');
                }
            }
            self.pos += 1;
            if end == Some(')') {
                return Ok(None);
            }
            capture = false;
        }
        let inner = self.alternation()?;
        self.pos += 1;
        (self.flags, self.verbose) = outer;
        if !capture {
            return Ok(Some(inner));
        }
        if inner == Piece::Newline {
            return Err(NewlineRequired);
        }
        Ok(Some(Piece::Other))
    }

    /// Scans `[...]`, which ends at the first `]` that makes it compile.
    fn class(&mut self) -> Piece {
        let class = self.rest();
        for (at, _) in class.match_indices(']') {
            if let Ok(regex) = BytesRegex::new(&format!(r"{}\A{}\z", self.flags, &class[..=at])) {
                self.pos += at + 1;
                return Self::class_piece(&regex);
            }
        }
        self.pos = self.pattern.len();
        Piece::Char
    }

    fn class_piece(regex: &BytesRegex) -> Piece {
        let matches_another = || {
            ('\0'..=char::MAX)
                .filter(|c| *c != '\n')
                .any(|c| regex.is_match(c.encode_utf8(&mut [0; 4]).as_bytes()))
                || (0x80..=0xFF).any(|byte| regex.is_match(&[byte]))
        };
        if regex.is_match(b"\n") && !matches_another() {
            Piece::Newline
        } else {
            Piece::Char
        }
    }

    fn escape(&mut self) -> Piece {
        let escaped = &self.rest()[1..];
        let kind = escaped.chars().next().unwrap_or_default();
        self.pos += 1 + kind.len_utf8();
        let braced = self.rest().starts_with('{');
        match kind {
            'n' | '\n' => Piece::Newline,
            'x' | 'u' | 'U' | 'p' | 'P' => {
                let len = match kind {
                    _ if braced => self.rest().find('}').map_or(0, |end| end + 1),
                    'x' => 2,
                    'u' => 4,
                    'U' => 8,
                    _ => self.rest().chars().next().map_or(0, char::len_utf8),
                };
                let value = self.rest().get(..len).unwrap_or_default();
                self.pos += value.len();
                let digits = value.trim_matches(|c: char| "{}".contains(c) || c.is_whitespace());
                if !matches!(kind, 'p' | 'P') && u32::from_str_radix(digits, 16) == Ok(0xA) {
                    Piece::Newline
                } else {
                    Piece::Char
                }
            }
            'A' | 'z' | 'b' | 'B' | '<' | '>' => Piece::Other,
            _ => Piece::Char,
        }
    }
}

pub(crate) struct GrepParams<'a> {
    pub matcher: &'a BytesRegex,
    pub context_lines: usize,
    pub file_glob: Option<&'a str>,
    /// Separator semantics for `file_glob` (production: [`PathFlavor::host`]).
    pub path_flavor: PathFlavor,
}

/// Accumulates rg's standard (non-heading, non-tty) output.
struct GrepPrinter {
    out: String,
    context_enabled: bool,
    overflowed: bool,
}

fn decimal_digits(n: u64) -> usize {
    if n == 0 { 1 } else { (n.ilog10() as usize) + 1 }
}

impl GrepPrinter {
    fn push(&mut self, line: &str) -> bool {
        let needed = line.len().saturating_add(1);
        if needed > GREP_MAX_OUTPUT_BYTES.saturating_sub(self.out.len()) {
            self.overflowed = true;
            return false;
        }
        self.out.push_str(line);
        self.out.push('\n');
        true
    }
}

struct FileSink<'a> {
    /// `None` when rg was handed a single file (no filename prefix).
    path: Option<&'a str>,
    printer: &'a mut GrepPrinter,
    started: bool,
}

impl FileSink<'_> {
    fn emit(&mut self, sep: char, line_number: Option<u64>, bytes: &[u8]) -> bool {
        // rg separates context groups of different files with `--` too.
        if !self.started {
            self.started = true;
            if self.printer.context_enabled && !self.printer.out.is_empty() && !self.push("--") {
                return false;
            }
        }
        let raw = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let line_number = line_number.unwrap_or(1);
        let sep_len = sep.len_utf8();
        let overhead = match self.path {
            Some(path) => path.len().saturating_add(sep_len),
            None => 0,
        }
        .saturating_add(decimal_digits(line_number))
        .saturating_add(sep_len)
        .saturating_add(1); // trailing '\n'
        let remaining = GREP_MAX_OUTPUT_BYTES.saturating_sub(self.printer.out.len());
        // Lossy UTF-8 decoding only expands bytes (invalid sequences become 3-byte U+FFFD), so
        // `raw.len()` is a strict lower bound on the formatted line body length.
        if overhead > remaining || raw.len() > remaining - overhead {
            self.printer.overflowed = true;
            return false;
        }
        let text_budget = remaining - overhead;
        let text = String::from_utf8_lossy(raw);
        if text.len() > text_budget {
            self.printer.overflowed = true;
            return false;
        }
        if let Some(path) = self.path {
            self.printer.out.push_str(path);
            self.printer.out.push(sep);
        }
        let _ = std::fmt::Write::write_fmt(&mut self.printer.out, format_args!("{line_number}"));
        self.printer.out.push(sep);
        self.printer.out.push_str(&text);
        self.printer.out.push('\n');
        true
    }

    fn push(&mut self, line: &str) -> bool {
        self.printer.push(line)
    }

    fn context_break(&mut self) -> bool {
        if self.printer.context_enabled {
            return self.push("--");
        }
        true
    }
}

/// Wraps a file handle so the stop check (timeout / cancel) runs on every buffer refill,
/// i.e. inside a single large file and not only between files.
struct StopAwareReader<'a, R> {
    inner: R,
    should_stop: &'a dyn Fn() -> Option<GrepStop>,
    stopped: &'a Cell<Option<GrepStop>>,
}

impl<R: Read> Read for StopAwareReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(reason) = (self.should_stop)() {
            self.stopped.set(Some(reason));
            return Err(io::Error::other("grep stopped"));
        }
        self.inner.read(buf)
    }
}

#[derive(Clone, Copy, Debug)]
enum TextEncoding {
    /// Nothing has been read yet.
    Unknown,
    /// UTF-8 or anything else: passed through as it is.
    Bytes,
    Utf16 {
        big_endian: bool,
    },
}

/// Drops a UTF-8 byte-order mark and transcodes UTF-16 (recognized by its BOM) to UTF-8 while
/// reading, as ripgrep does. A file without a BOM passes through with its read sizes unchanged, so
/// NUL detection sees the same chunks.
struct BomReader<R> {
    inner: R,
    encoding: TextEncoding,
    /// UTF-16 input not decoded yet: between reads, at most a lead surrogate and an odd byte.
    raw: Vec<u8>,
    /// Decoded text, handed out up to `text_pos`.
    text: String,
    text_pos: usize,
}

impl<R: Read> BomReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            encoding: TextEncoding::Unknown,
            raw: Vec::new(),
            text: String::new(),
            text_pos: 0,
        }
    }

    fn read_utf16(&mut self, buf: &mut [u8], big_endian: bool) -> io::Result<usize> {
        loop {
            let ready = &self.text.as_bytes()[self.text_pos..];
            if !ready.is_empty() {
                let len = ready.len().min(buf.len());
                buf[..len].copy_from_slice(&ready[..len]);
                self.text_pos += len;
                return Ok(len);
            }
            self.text.clear();
            self.text_pos = 0;
            self.decode_utf16(big_endian);
            if !self.text.is_empty() {
                continue;
            }

            let pending = self.raw.len();
            self.raw.resize(pending + GREP_READ_BUFFER_BYTES, 0);
            let read = self.inner.read(&mut self.raw[pending..]);
            self.raw
                .truncate(pending + read.as_ref().copied().unwrap_or(0));
            if read? == 0 {
                if self.raw.is_empty() {
                    return Ok(0);
                }
                // The file ends inside a character.
                self.raw.clear();
                self.text.push(char::REPLACEMENT_CHARACTER);
            }
        }
    }

    /// Moves every complete character of `raw` to `text`.
    fn decode_utf16(&mut self, big_endian: bool) {
        let mut units: Vec<u16> = self
            .raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|unit| match big_endian {
                true => u16::from_be_bytes(*unit),
                false => u16::from_le_bytes(*unit),
            })
            .collect();
        // A lead surrogate at the end waits for the other half of its pair.
        units.pop_if(|unit| (0xD800..0xDC00).contains(unit));
        self.raw.drain(..units.len() * 2);
        self.text
            .extend(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
    }
}

impl<R: Read> Read for BomReader<R> {
    /// `buf` must hold a BOM (3 bytes) on the first call; the search's `BufReader` passes 64 KiB.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let TextEncoding::Unknown = self.encoding {
            let mut len = 0;
            while len < 3 {
                match self.inner.read(&mut buf[len..]) {
                    Ok(0) => break,
                    Ok(n) => len += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            self.encoding = TextEncoding::Bytes;
            match buf[..len] {
                [0xEF, 0xBB, 0xBF, ..] => {
                    buf.copy_within(3..len, 0);
                    len -= 3;
                    if len == 0 {
                        // Not the end of the file yet.
                        return self.inner.read(buf);
                    }
                }
                [a @ (0xFF | 0xFE), b @ (0xFF | 0xFE), ..] if a != b => {
                    self.encoding = TextEncoding::Utf16 {
                        big_endian: a == 0xFE,
                    };
                    self.raw.extend_from_slice(&buf[2..len]);
                }
                _ => {}
            }
            if let TextEncoding::Bytes = self.encoding {
                return Ok(len);
            }
        }
        match self.encoding {
            TextEncoding::Utf16 { big_endian } => self.read_utf16(buf, big_endian),
            _ => self.inner.read(buf),
        }
    }
}

/// Reusable per-search scratch buffers for line-oriented scanning.
struct LineSearcher {
    line_buf: Vec<u8>,
    before: VecDeque<(u64, Vec<u8>)>,
}

impl LineSearcher {
    fn new(context_lines: usize) -> Self {
        Self {
            line_buf: Vec::new(),
            before: VecDeque::with_capacity(context_lines),
        }
    }

    fn reset(&mut self) {
        if self.line_buf.capacity() > GREP_READ_BUFFER_BYTES {
            self.line_buf = Vec::new();
        } else {
            self.line_buf.clear();
        }
        self.before.clear();
    }

    /// Scans `reader` line-by-line (terminated by `b'\n'`), quitting immediately without emitting
    /// matches from any read chunk that contains a NUL byte (`BinaryDetection::quit(0)` semantics).
    fn search_reader<R: Read>(
        &mut self,
        matcher: &BytesRegex,
        context_lines: usize,
        reader: R,
        sink: &mut FileSink<'_>,
    ) -> io::Result<()> {
        self.reset();
        let mut reader = BufReader::with_capacity(GREP_READ_BUFFER_BYTES, BomReader::new(reader));
        let line_buf = &mut self.line_buf;
        let before = &mut self.before;
        let mut line_no: u64 = 0;
        let mut after_remaining: usize = 0;
        let mut last_emitted_line: Option<u64> = None;

        let mut handle_line = |line: &[u8]| -> bool {
            line_no += 1;
            if matcher.is_match(line) {
                let first_in_group = before.front().map_or(line_no, |(n, _)| *n);
                if context_lines > 0
                    && let Some(prev) = last_emitted_line
                    && first_in_group > prev + 1
                    && !sink.context_break()
                {
                    return false;
                }
                while let Some((ctx_no, ctx_line)) = before.pop_front() {
                    if !sink.emit('-', Some(ctx_no), &ctx_line) {
                        return false;
                    }
                }
                if !sink.emit(':', Some(line_no), line) {
                    return false;
                }
                last_emitted_line = Some(line_no);
                after_remaining = context_lines;
            } else if after_remaining > 0 {
                if !sink.emit('-', Some(line_no), line) {
                    return false;
                }
                last_emitted_line = Some(line_no);
                after_remaining -= 1;
            } else if context_lines > 0 {
                if before.len() == context_lines {
                    before.pop_front();
                }
                before.push_back((line_no, line.to_vec()));
            }
            true
        };

        loop {
            let chunk = match reader.fill_buf() {
                Ok([]) => break,
                Ok(bytes) => bytes,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if memchr::memchr(b'\0', chunk).is_some() {
                return Ok(());
            }
            let chunk_len = chunk.len();
            let mut pos = 0;
            let mut keep_going = true;
            while pos < chunk_len {
                let rest = &chunk[pos..];
                match memchr::memchr(b'\n', rest) {
                    Some(rel) => {
                        if line_buf.is_empty() {
                            keep_going = handle_line(&rest[..rel]);
                        } else {
                            line_buf.extend_from_slice(&rest[..rel]);
                            keep_going = handle_line(line_buf);
                            line_buf.clear();
                        }
                        pos += rel + 1;
                        if !keep_going {
                            break;
                        }
                    }
                    None => {
                        line_buf.extend_from_slice(rest);
                        break;
                    }
                }
            }
            reader.consume(chunk_len);
            if !keep_going {
                return Ok(());
            }
        }
        if !line_buf.is_empty() {
            let _ = handle_line(line_buf);
            line_buf.clear();
        }
        Ok(())
    }
}

fn search_one(
    searcher: &mut LineSearcher,
    params: &GrepParams<'_>,
    file: impl Read,
    display: Option<&str>,
    printer: &mut GrepPrinter,
    should_stop: &dyn Fn() -> Option<GrepStop>,
) -> Option<GrepOutcome> {
    let stopped = Cell::new(None);
    let reader = StopAwareReader {
        inner: file,
        should_stop,
        stopped: &stopped,
    };
    let mut sink = FileSink {
        path: display,
        printer,
        started: false,
    };
    // Per-file read errors are skipped, like rg (which reports them on stderr).
    let _ = searcher.search_reader(params.matcher, params.context_lines, reader, &mut sink);
    if let Some(reason) = stopped.get() {
        return Some(GrepOutcome::Stopped(reason));
    }
    if printer.overflowed {
        return Some(GrepOutcome::Overflow);
    }
    None
}

/// Runs a grep over `root` (a file or directory) with ripgrep's defaults.
pub(crate) fn run_grep(
    root: &Path,
    params: &GrepParams<'_>,
    checker: &dyn Fn(&Path) -> bool,
    should_stop: &dyn Fn() -> Option<GrepStop>,
) -> ToolResult<GrepOutcome> {
    let mut searcher = LineSearcher::new(params.context_lines);
    let mut printer = GrepPrinter {
        out: String::new(),
        context_enabled: params.context_lines > 0,
        overflowed: false,
    };

    let meta = fs::metadata(root).map_err(|e| {
        ToolError::Execution(format!("Search path not found '{}': {e}", root.display()))
    })?;

    if meta.is_file() {
        // rg searches an explicit file path regardless of hidden/ignore/--glob rules and prints
        // matches without a filename.
        let file = open_search_file(root, checker).map_err(|e| {
            ToolError::Execution(format!("grep could not open '{}': {e}", root.display()))
        })?;
        if let Some(outcome) =
            search_one(&mut searcher, params, file, None, &mut printer, should_stop)
        {
            return Ok(outcome);
        }
        return Ok(GrepOutcome::Output {
            text: printer.out,
            skipped_documents: 0,
        });
    }

    let mut walk = WalkBuilder::new(root);
    walk.hidden(true)
        .parents(true)
        .ignore(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .require_git(true)
        .follow_links(false)
        .add_custom_ignore_filename(".rgignore")
        .sort_by_file_path(|a, b| a.cmp(b));
    if let Some(raw_glob) = params.file_glob {
        // TS grep: `--glob normalizeGlobPattern(fileGlob)`; on Windows `src\**\*.ts` uses `\`
        // as a separator, while POSIX escapes such as `\*` are kept.
        let glob_pat = &*normalize_glob_pattern(raw_glob, params.path_flavor);
        let mut ov = OverrideBuilder::new(root);
        ov.add(glob_pat).map_err(|e| {
            ToolError::InvalidArguments(format!("Invalid fileGlob '{glob_pat}': {e}"))
        })?;
        let built = ov
            .build()
            .map_err(|e| ToolError::InvalidArguments(format!("Invalid fileGlob: {e}")))?;
        walk.overrides(built);
    }
    walk.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            return !is_never_searched_dir_name(&entry.file_name().to_string_lossy());
        }
        true
    });

    let mut skipped_documents = 0;
    for item in walk.build() {
        if let Some(reason) = should_stop() {
            return Ok(GrepOutcome::Stopped(reason));
        }
        let Ok(entry) = item else { continue };
        // The walker reports the entry's own type (no symlink following).
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        if DocumentKind::from_path(path).is_some() {
            skipped_documents += 1;
            continue;
        }
        let Ok(file) = open_search_file(path, checker) else {
            continue;
        };
        let display = path.to_string_lossy();
        if let Some(outcome) = search_one(
            &mut searcher,
            params,
            file,
            Some(&display),
            &mut printer,
            should_stop,
        ) {
            return Ok(outcome);
        }
    }
    Ok(GrepOutcome::Output {
        text: printer.out,
        skipped_documents,
    })
}

/// Greps the text of one Office or PDF file. Line numbers match those of the `read` tool.
fn grep_document(
    ctx: &ToolExecutionContext,
    path: &Path,
    kind: DocumentKind,
    params: &GrepParams<'_>,
    should_stop: &dyn Fn() -> Option<GrepStop>,
) -> ToolResult<GrepOutcome> {
    let mut text = String::new();
    let mut stopped = None;
    stream_document_text(ctx, path, kind, &mut |piece| {
        text.push_str(piece);
        stopped = should_stop();
        stopped.is_some()
    })?;
    if let Some(reason) = stopped {
        return Ok(GrepOutcome::Stopped(reason));
    }
    let mut printer = GrepPrinter {
        out: String::new(),
        context_enabled: params.context_lines > 0,
        overflowed: false,
    };
    let mut searcher = LineSearcher::new(params.context_lines);
    let reader = text.as_bytes();
    let outcome = search_one(
        &mut searcher,
        params,
        reader,
        None,
        &mut printer,
        should_stop,
    );
    Ok(outcome.unwrap_or(GrepOutcome::Output {
        text: printer.out,
        skipped_documents: 0,
    }))
}

/// Directories grep never enters, even when `fileGlob` would whitelist them: VCS internals
/// and credential stores. (rg with `--glob '**/*'` would descend into these; the deny is a
/// deliberate safety floor on top of the per-file read checks.)
/// Matched ASCII case-insensitively: on case-insensitive volumes (macOS, Windows) `.GIT` or
/// `.SSH` name the same directory.
fn is_never_searched_dir_name(name: &str) -> bool {
    [".git", ".ssh", ".aws", ".gnupg", ".kube", ".azure"]
        .iter()
        .any(|denied| name.eq_ignore_ascii_case(denied))
}

/// The stop check used by the tool: the whole-search deadline, then user cancellation.
fn deadline_stop_check(
    deadline: Instant,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> impl Fn() -> Option<GrepStop> {
    move || {
        if is_cancelled(cancel_rx.as_ref()) {
            return Some(GrepStop::Aborted);
        }
        if Instant::now() >= deadline {
            return Some(GrepStop::Timeout);
        }
        None
    }
}

pub struct GrepTool;

#[async_trait]
impl BuiltinTool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents for a regex pattern using ripgrep (rg). Returns matching lines with filenames and line numbers. Folder searches skip Word, Excel, PowerPoint, and PDF files; pass the path of one to search its text. Defaults to a 300s timeout."
    }

    fn input_schema(&self) -> Value {
        interned_grep_schema().schema().clone()
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let args = interned_grep_schema().normalize_args(raw_args)?;
        let pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("pattern is required".to_owned()))?
            .to_owned();
        if pattern.is_empty() {
            return Err(ToolError::InvalidArguments(
                "pattern must not be empty".to_owned(),
            ));
        }
        let timeout_secs = args
            .get("timeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_GREP_TIMEOUT_SECS)
            .clamp(1, MAX_GREP_TIMEOUT_SECS);
        // The TS deadline starts before path validation and covers the whole search.
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);

        let target = match args.get("path").and_then(Value::as_str) {
            Some(p) if !p.trim().is_empty() => lexical_tool_path(p, &ctx.working_directory)?,
            _ => ctx.working_directory.clone(),
        };
        let root = assert_read_path_allowed(&target, ctx)?;
        let file_glob = args
            .get("fileGlob")
            .and_then(Value::as_str)
            .filter(|g| !g.is_empty())
            .map(str::to_owned);
        let case_sensitive = args
            .get("caseSensitive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let context_lines = args
            .get("contextLines")
            .and_then(Value::as_u64)
            .map_or(0, |n| n.min(MAX_GREP_CONTEXT_LINES)) as usize;

        let checker = create_read_path_checker(ctx);
        let cancel_rx = ctx.cancel_rx.clone();
        let document = DocumentKind::from_path(&root).filter(|_| root.is_file());
        let ctx = ctx.clone();

        tokio::task::spawn_blocking(move || -> ToolResult<ToolOutput> {
            let matcher = build_grep_regex(&pattern, case_sensitive).map_err(|e| {
                ToolError::InvalidArguments(format!("Invalid regex pattern '{pattern}': {e}"))
            })?;
            let params = GrepParams {
                matcher: &matcher,
                context_lines,
                file_glob: file_glob.as_deref(),
                path_flavor: PathFlavor::host(),
            };
            let should_stop = deadline_stop_check(deadline, cancel_rx);
            let outcome = match document {
                Some(kind) => grep_document(&ctx, &root, kind, &params, &should_stop)?,
                None => run_grep(&root, &params, &checker, &should_stop)?,
            };
            let text = match outcome {
                GrepOutcome::Output {
                    mut text,
                    skipped_documents,
                } => {
                    if text.is_empty() {
                        text.push_str("No matches found.");
                    } else if document.is_some() {
                        return Ok(file_text(text));
                    }
                    if skipped_documents > 0 {
                        text.push_str(&format!(
                            "\n[Not searched: {skipped_documents} Word, Excel, PowerPoint, or PDF file(s). To search one, pass its path.]"
                        ));
                    }
                    text
                }
                GrepOutcome::Overflow => format!(
                    "grep failed: output exceeded the {GREP_MAX_OUTPUT_BYTES}-byte buffer (ERR_CHILD_PROCESS_STDIO_MAXBUFFER). Narrow pattern, path, or fileGlob."
                ),
                GrepOutcome::Stopped(GrepStop::Timeout) => {
                    format!("grep timed out after {timeout_secs}s.")
                }
                GrepOutcome::Stopped(GrepStop::Aborted) => "grep aborted.".to_owned(),
            };
            Ok(ToolOutput::Text(text))
        })
        .await
        .map_err(|e| ToolError::Execution(format!("Grep task panicked: {e}")))?
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::io::Write;

    use super::*;

    fn allow_all(_: &Path) -> bool {
        true
    }

    #[test]
    fn fast_glob_dot_and_segment_semantics() {
        let cases: &[(&str, &str, bool)] = &[
            ("**/*", "a.ts", true),
            ("**/*", ".env", false),
            ("**/*", ".venv/x.ts", false),
            ("**/*", "src/.hidden.ts", false),
            ("**/*", "node_modules/p/n.ts", true),
            ("*.ts", "a.ts", true),
            ("*.ts", "src/b.ts", false),
            ("**/*.ts", "src/b.ts", true),
            ("**/*.ts", "a.ts", true),
            (".*", ".env", true),
            ("**/.*", "src/.hidden.ts", true),
            ("**/.*", ".venv/.x", false),
            (".venv/**", ".venv/v.ts", true),
            ("**/.hid/*", "src/.hid/c.ts", true),
            ("lit{a,b}.ts", "lit{a,b}.ts", true),
            ("{a,b}.ts", "a.ts", false),
            ("sub/**", "sub/deep/d.ts", true),
            ("src/**/*.ts", "src/b.ts", true),
            ("src/**/*.ts", "src/x/y/b.ts", true),
            ("[ab].ts", "a.ts", true),
            ("[!a].ts", "a.ts", false),
            ("[!a].ts", "b.ts", true),
            ("+(a|b).ts", "a.ts", true),
            ("@(a).ts", "b.ts", false),
            ("?.ts", "a.ts", true),
            ("?.ts", "ab.ts", false),
            ("./src/*", "src/b.ts", true),
            (r"\*.ts", "*.ts", true),
            (r"\*.ts", "a.ts", false),
            ("sub/**/", "sub/deep/d.ts", false),
            ("!a.ts", "a.ts", false),
        ];
        for (pattern, path, expected) in cases {
            let glob = FastGlob::new(pattern).unwrap();
            assert_eq!(glob.is_match(path), *expected, "{pattern} vs {path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn open_search_file_refuses_symlinks_and_non_regular_files() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, "secret").unwrap();
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(open_search_file(&target, &allow_all).is_ok());
        // O_NOFOLLOW: a symlink swapped in for a walked file is never opened.
        let err = open_search_file(&link, &allow_all).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound, "{err}");
        // fstat: directories (and other non-regular files) are refused.
        assert!(open_search_file(tmp.path(), &allow_all).is_err());
        // The checker runs on the walked path before anything is opened.
        let deny = |_: &Path| false;
        assert_eq!(
            open_search_file(&target, &deny).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    /// The shared checked open clears `O_NONBLOCK` (set so a swapped-in FIFO cannot block the
    /// open) before the search reads the handle.
    #[cfg(unix)]
    #[test]
    fn open_search_file_restores_blocking_mode() {
        use std::os::fd::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("f.txt");
        fs::write(&target, "x").unwrap();
        let file = open_search_file(&target, &allow_all).unwrap();
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0, "O_NONBLOCK left set");
    }

    #[test]
    fn never_searched_dir_names_match_case_insensitively() {
        for name in [
            ".git", ".GIT", ".Git", ".SSH", ".Aws", ".GnuPG", ".KUBE", ".Azure",
        ] {
            assert!(is_never_searched_dir_name(name), "{name}");
        }
        for name in ["git", ".github", "ssh", ".gitx"] {
            assert!(!is_never_searched_dir_name(name), "{name}");
        }
    }

    /// `.GIT` (another spelling of `.git` on case-insensitive volumes) stays unsearched even
    /// when `fileGlob` whitelists hidden paths.
    #[test]
    fn grep_never_enters_uppercase_vcs_or_credential_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        for dir in [".GIT", ".SSH", "src"] {
            fs::create_dir_all(tmp.path().join(dir)).unwrap();
            fs::write(tmp.path().join(dir).join("f.txt"), "needle\n").unwrap();
        }
        let matcher = build_grep_regex("needle", true).unwrap();
        let params = GrepParams {
            matcher: &matcher,
            context_lines: 0,
            file_glob: Some("**/*"),
            path_flavor: PathFlavor::Posix,
        };
        let GrepOutcome::Output { text: out, .. } =
            run_grep(tmp.path(), &params, &allow_all, &|| None).unwrap()
        else {
            panic!("expected output");
        };
        assert!(out.contains("src"), "{out}");
        assert!(!out.contains(".GIT") && !out.contains(".SSH"), "{out}");
    }

    /// TS grep passes `normalizeGlobPattern(fileGlob)` to rg: on Windows `\` in `fileGlob` is a
    /// separator, while POSIX keeps `\*` as an escape.
    #[test]
    fn grep_file_glob_backslashes_are_separators_on_windows_only() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub").join("a.rs"), "needle\n").unwrap();
        fs::write(tmp.path().join("b.rs"), "needle\n").unwrap();
        let matcher = build_grep_regex("needle", true).unwrap();
        let run = |glob: &str, flavor: PathFlavor| {
            let params = GrepParams {
                matcher: &matcher,
                context_lines: 0,
                file_glob: Some(glob),
                path_flavor: flavor,
            };
            match run_grep(tmp.path(), &params, &allow_all, &|| None).unwrap() {
                GrepOutcome::Output { text, .. } => text,
                other => panic!("{other:?}"),
            }
        };
        let windows = run(r"sub\*.rs", PathFlavor::Windows);
        assert!(
            windows.contains("a.rs") && !windows.contains("b.rs"),
            "{windows}"
        );
        // POSIX: `\*` is a literal `*`, so nothing matches.
        assert_eq!(run(r"sub\*.rs", PathFlavor::Posix), "");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_search_file_rechecks_the_handle_real_path() {
        let tmp = tempfile::tempdir().unwrap();
        let real_dir = tmp.path().join("secret-dir");
        fs::create_dir_all(&real_dir).unwrap();
        fs::write(real_dir.join("f.txt"), "secret").unwrap();
        // An intermediate directory swapped for a symlink: O_NOFOLLOW only covers the final
        // component, so the real-path re-check must catch it.
        let alias_dir = tmp.path().join("alias");
        std::os::unix::fs::symlink(&real_dir, &alias_dir).unwrap();
        let deny_secret = |p: &Path| !p.starts_with(&real_dir);
        let err = open_search_file(&alias_dir.join("f.txt"), &deny_secret).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    fn big_file(dir: &Path, lines: usize) -> PathBuf {
        let path = dir.join("big.txt");
        let mut f = fs::File::create(&path).unwrap();
        writeln!(f, "needle first").unwrap();
        for i in 0..lines {
            writeln!(
                f,
                "filler line {i} with some padding text to make it longer"
            )
            .unwrap();
        }
        writeln!(f, "needle last").unwrap();
        path
    }

    #[test]
    fn timeout_is_applied_within_a_single_large_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = big_file(tmp.path(), 200_000); // ~12MB, many buffer refills
        let matcher = build_grep_regex("needle", true).unwrap();
        let params = GrepParams {
            matcher: &matcher,
            context_lines: 0,
            file_glob: None,
            path_flavor: PathFlavor::host(),
        };

        // Unbounded run sees both matches.
        let full = run_grep(&path, &params, &allow_all, &|| None).unwrap();
        assert_eq!(
            full,
            GrepOutcome::Output {
                text: "1:needle first\n200002:needle last\n".to_owned(),
                skipped_documents: 0,
            }
        );

        // The stop check fires on the third read of the same file: the search stops mid-file.
        let reads = Cell::new(0usize);
        let stop_mid_file = || {
            reads.set(reads.get() + 1);
            (reads.get() >= 3).then_some(GrepStop::Timeout)
        };
        let outcome = run_grep(&path, &params, &allow_all, &stop_mid_file).unwrap();
        assert_eq!(outcome, GrepOutcome::Stopped(GrepStop::Timeout));
        assert_eq!(reads.get(), 3, "stopped inside the file, not after it");

        // The production deadline check: an elapsed deadline stops a single-file search, which
        // has no between-files checkpoint at all.
        let expired = deadline_stop_check(Instant::now(), None);
        let outcome = run_grep(&path, &params, &allow_all, &expired).unwrap();
        assert_eq!(outcome, GrepOutcome::Stopped(GrepStop::Timeout));
    }

    #[test]
    fn file_sink_checks_remaining_budget_before_appending() {
        assert_eq!(decimal_digits(0), 1);
        assert_eq!(decimal_digits(9), 1);
        assert_eq!(decimal_digits(10), 2);
        assert_eq!(decimal_digits(u64::MAX), 20);

        // Exact fit succeeds: "a.ts:10:hi\n" is 11 bytes.
        let mut printer = GrepPrinter {
            out: "x".repeat(GREP_MAX_OUTPUT_BYTES - 11),
            context_enabled: false,
            overflowed: false,
        };
        let mut sink = FileSink {
            path: Some("a.ts"),
            printer: &mut printer,
            started: false,
        };
        assert!(sink.emit(':', Some(10), b"hi\n"));
        assert!(!printer.overflowed);
        assert_eq!(printer.out.len(), GREP_MAX_OUTPUT_BYTES);
        assert!(printer.out.ends_with("a.ts:10:hi\n"));

        // One byte over overflows without growing `printer.out`.
        let mut printer = GrepPrinter {
            out: "x".repeat(GREP_MAX_OUTPUT_BYTES - 10),
            context_enabled: false,
            overflowed: false,
        };
        let mut sink = FileSink {
            path: Some("a.ts"),
            printer: &mut printer,
            started: false,
        };
        assert!(!sink.emit(':', Some(10), b"hi\n"));
        assert!(printer.overflowed);
        assert_eq!(printer.out.len(), GREP_MAX_OUTPUT_BYTES - 10);

        // Invalid UTF-8 whose lossy expansion crosses the budget overflows without appending.
        // Overhead for "1:" + "\n" is 3 bytes; raw b"\xff" is 1 byte but expands to 3 bytes (6 > 5).
        let mut printer = GrepPrinter {
            out: "x".repeat(GREP_MAX_OUTPUT_BYTES - 5),
            context_enabled: false,
            overflowed: false,
        };
        let mut sink = FileSink {
            path: None,
            printer: &mut printer,
            started: false,
        };
        assert!(!sink.emit(':', Some(1), b"\xff\n"));
        assert!(printer.overflowed);
        assert_eq!(printer.out.len(), GREP_MAX_OUTPUT_BYTES - 5);
    }

    fn grep_bytes(pattern: &str, data: &[u8]) -> String {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.cs");
        fs::write(&path, data).unwrap();
        let matcher = build_grep_regex(pattern, true).unwrap();
        let params = GrepParams {
            matcher: &matcher,
            context_lines: 0,
            file_glob: None,
            path_flavor: PathFlavor::host(),
        };
        match run_grep(&path, &params, &allow_all, &|| None).unwrap() {
            GrepOutcome::Output { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
        format!("\u{feff}{text}")
            .encode_utf16()
            .flat_map(|unit| match big_endian {
                true => unit.to_be_bytes(),
                false => unit.to_le_bytes(),
            })
            .collect()
    }

    #[test]
    fn grep_strips_a_utf8_bom_and_transcodes_utf16() {
        let text = "using System;\nclass Ünï { } // 🦀\n";
        let bom = [b"\xEF\xBB\xBF", text.as_bytes()].concat();
        for data in [
            text.as_bytes().to_vec(),
            bom,
            utf16(text, false),
            utf16(text, true),
        ] {
            assert_eq!(grep_bytes("^using", &data), "1:using System;\n");
            assert_eq!(grep_bytes("Ü.*🦀$", &data), "2:class Ünï { } // 🦀\n");
        }
        assert_eq!(grep_bytes(".", b"\xEF\xBB\xBF"), "");
        assert_eq!(grep_bytes(".", b"\xFF\xFE"), "");
    }

    #[test]
    fn grep_utf16_is_streamed_across_buffers_and_keeps_nul_detection() {
        // An odd line length moves surrogate pairs across every read boundary.
        let line = format!("{}🦀needle\n", "x".repeat(76));
        let text = line.repeat(5_000);
        let expected: String = (1..=5_000).map(|n| format!("{n}:{line}")).collect();
        assert!(grep_bytes("🦀needle$", &utf16(&text, false)) == expected);

        assert_eq!(grep_bytes("needle", &utf16("needle\n\0", false)), "");
        // Truncated input ends in U+FFFD: half a unit, or half a surrogate pair.
        let mut cut = utf16("needle🦀", false);
        cut.pop();
        assert_eq!(grep_bytes("needle", &cut), "1:needle\u{fffd}\n");
        cut.pop();
        assert_eq!(grep_bytes("needle", &cut), "1:needle\u{fffd}\n");
    }

    /// Verdicts checked against grep-regex 0.1.15 with `line_terminator(b'\n')`.
    #[test]
    fn grep_refuses_patterns_that_need_a_newline() {
        for refused in [
            "foo\nbar",
            r"foo\nbar",
            r"\n",
            r"a\x0Ab",
            r"a\x{A}b",
            "a\\u{A}b",
            r"a\n?",
            r"a(\n|$)",
            r"a|b\n",
            r"(\n)",
            r"[\n]",
            r"[\s&&\n]",
            "(?x) a \\n # c",
            "(?x: a ) \n",
        ] {
            let err = build_grep_regex(refused, true).unwrap_err();
            assert_eq!(err, r#"the literal "\n" is not allowed in a regex"#);
        }
        for accepted in [
            r"\s",
            r"[^a]",
            r"[\n;]",
            r"(\n|;)",
            r"(?:a|\n|b)",
            r"\\n",
            r"[]\n]",
            r"\x41",
            "(?x) a # not \\n\n b",
            "(?x)\n a",
        ] {
            assert!(build_grep_regex(accepted, true).is_ok(), "{accepted:?}");
        }
        assert_eq!(grep_bytes(r"a[\n;]", b"a;\na\n"), "1:a;\n");
        // Refused by grep-regex, although the other choice can match.
        assert_eq!(grep_bytes(r"\d|\n", b"a\n1\n"), "2:1\n");
    }

    #[test]
    fn grep_accepts_patterns_over_the_regex_crate_default_size_limit() {
        let pattern = r"\w{400}";
        assert!(BytesRegex::new(pattern).is_err());
        assert!(build_grep_regex(pattern, true).is_ok());
    }

    #[test]
    fn line_searcher_quits_on_nul_and_handles_context_breaks_and_trailing_line() {
        let matcher = build_grep_regex("hit", true).unwrap();
        let run = |data: &[u8], ctx: usize| {
            let mut searcher = LineSearcher::new(ctx);
            let mut printer = GrepPrinter {
                out: String::new(),
                context_enabled: ctx > 0,
                overflowed: false,
            };
            let mut sink = FileSink {
                path: None,
                printer: &mut printer,
                started: false,
            };
            searcher
                .search_reader(&matcher, ctx, data, &mut sink)
                .unwrap();
            printer.out
        };

        // NUL byte in the read chunk suppresses matches from that chunk.
        assert_eq!(run(b"hit 1\n\x00hit 2\n", 0), "");
        // Adjacent context windows (gap of 0) must not emit `--`.
        assert_eq!(
            run(b"hit 1\n2\n3\nhit 4", 1),
            "1:hit 1\n2-2\n3-3\n4:hit 4\n"
        );
        // Gap of 1 line emits `--`.
        assert_eq!(
            run(b"hit 1\n2\n3\n4\nhit 5\n", 1),
            "1:hit 1\n2-2\n--\n4-4\n5:hit 5\n"
        );
        // Empty input emits nothing.
        assert_eq!(run(b"", 1), "");
    }
}
