//! Lexical path containment checks that run before any filesystem call.
//!
//! Resolving an untrusted path can itself leak (a Windows UNC path opens SMB to the named host, a
//! macOS `/net` path triggers an automount), so callers gate the spelling here first and re-check
//! the canonical path afterwards.

use std::fs;
use std::path::{Component, Path, PathBuf};

pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_existing_ancestor(path: &Path) -> PathBuf {
    let mut cursor = path;
    let mut tail = Vec::new();
    loop {
        if let Ok(canon) = fs::canonicalize(cursor) {
            let mut result = canon;
            for part in tail.into_iter().rev() {
                result.push(part);
            }
            return result;
        }
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => return path.to_path_buf(),
        }
    }
}

/// Canonicalize the existing ancestor and join the remaining leaf components so symlinks
/// (like `/tmp` -> `/private/tmp` on macOS) cannot bypass boundary checks. Parent components
/// are resolved against the physical directory the kernel would be in at that point: for
/// `link/../file`, `link` is resolved before `..` is applied rather than collapsed away
/// lexically first.
pub fn canonicalize_with_missing_tail(path: &Path) -> PathBuf {
    let mut physical = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(canon) = fs::canonicalize(&physical) {
                    physical = canon;
                }
                physical.pop();
            }
            other => physical.push(other.as_os_str()),
        }
    }
    resolve_existing_ancestor(&physical)
}

/// Path syntax the lexical containment gate parses. The gate never touches the filesystem, so
/// both flavors can be exercised on any host; production uses [`PathFlavor::host`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathFlavor {
    Posix,
    Windows,
}

impl PathFlavor {
    pub fn host() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Posix
        }
    }
}

/// Path forms that make the OS reach a remote host or a raw device as soon as the path is
/// opened or resolved. Such a path is rejected before any filesystem call unless it lies
/// lexically inside a configured root that is itself such a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialPathKind {
    /// `\\server\share\...` (also `//server/share`, `\\?\UNC\server\share`): Windows contacts
    /// `server` over SMB/WebDAV and authenticates with the user's NTLM credentials.
    Unc,
    /// `\\.\name` Win32 device namespace (pipes, raw volumes, `\\.\UNC\...`).
    Device,
    /// `\\?\name` / `\??\name` verbatim paths other than a plain drive
    /// (`\\?\GLOBALROOT\...`, `\\?\Volume{...}`). `\\?\C:\x` is treated as `C:\x`.
    Verbatim,
    /// `/net/...` or `/Network/...` automount trees (macOS autofs, Linux `-hosts` maps).
    Automount,
}

/// A path parsed and normalized purely lexically (`.`/`..` collapsed, separators unified,
/// Windows verbatim-drive and verbatim-UNC spellings folded onto their plain forms, Windows
/// case folded). Never touches the filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexicalPath {
    kind: Option<SpecialPathKind>,
    /// Root prefix: `/` (posix absolute), `c:\` (drive absolute), `c:` (drive-relative),
    /// `\` (current-drive rooted), `\\server\share`, `\\.\name`, `\\?\name`, or empty.
    prefix: String,
    segments: Vec<String>,
}

impl LexicalPath {
    pub fn parse(raw: &str, flavor: PathFlavor) -> Self {
        match flavor {
            PathFlavor::Posix => Self::parse_posix(raw),
            PathFlavor::Windows => Self::parse_windows(raw),
        }
    }

    pub fn kind(&self) -> Option<SpecialPathKind> {
        self.kind
    }

    /// Whether `self` is `root` or lies beneath it (component-wise, never a string prefix).
    pub fn is_inside(&self, root: &LexicalPath) -> bool {
        self.prefix == root.prefix
            && root.segments.len() <= self.segments.len()
            && root
                .segments
                .iter()
                .zip(&self.segments)
                .all(|(r, s)| r == s)
    }

    /// The segments of `self` below `root` when `self` is `root` or lies beneath it.
    pub fn segments_below(&self, root: &LexicalPath) -> Option<&[String]> {
        self.is_inside(root)
            .then(|| &self.segments[root.segments.len()..])
    }

    /// [`Self::is_inside`] with ASCII case folding, for deny-side checks (over-blocking on a
    /// case-sensitive filesystem is safe; under-blocking on a case-insensitive one is not).
    pub fn is_inside_ignore_ascii_case(&self, root: &LexicalPath) -> bool {
        self.prefix.eq_ignore_ascii_case(&root.prefix)
            && root.segments.len() <= self.segments.len()
            && root
                .segments
                .iter()
                .zip(&self.segments)
                .all(|(r, s)| r.eq_ignore_ascii_case(s))
    }

    fn push_segments(segments: &mut Vec<String>, rest: &str, seps: &[char], fold: bool) {
        for seg in rest.split(seps) {
            match seg {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                other if fold => segments.push(other.to_lowercase()),
                other => segments.push(other.to_owned()),
            }
        }
    }

    fn parse_posix(raw: &str) -> Self {
        let (prefix, rest) = match raw.strip_prefix('/') {
            Some(rest) => ("/".to_owned(), rest),
            None => (String::new(), raw),
        };
        let mut segments = Vec::new();
        Self::push_segments(&mut segments, rest, &['/'], false);
        let kind = (prefix == "/"
            && segments.len() >= 2
            && (segments[0].eq_ignore_ascii_case("net")
                || segments[0].eq_ignore_ascii_case("network")))
        .then_some(SpecialPathKind::Automount);
        Self {
            kind,
            prefix,
            segments,
        }
    }

    fn parse_windows(raw: &str) -> Self {
        let s = raw.replace('/', "\\");
        let (kind, prefix, rest): (Option<SpecialPathKind>, String, &str) =
            if let Some(after) = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\??\")) {
                if let Some((drive, rest)) = split_windows_drive(after) {
                    (None, drive, rest)
                } else if let Some(unc) = after
                    .get(..3)
                    .filter(|head| head.eq_ignore_ascii_case("UNC"))
                    .map(|_| &after[3..])
                    .filter(|tail| tail.is_empty() || tail.starts_with('\\'))
                {
                    let (prefix, rest) = split_unc_server_share(unc);
                    (Some(SpecialPathKind::Unc), prefix, rest)
                } else {
                    let (name, rest) = after.split_once('\\').unwrap_or((after, ""));
                    (
                        Some(SpecialPathKind::Verbatim),
                        format!(r"\\?\{}", name.to_lowercase()),
                        rest,
                    )
                }
            } else if let Some(after) = s.strip_prefix(r"\\.\") {
                let (name, rest) = after.split_once('\\').unwrap_or((after, ""));
                (
                    Some(SpecialPathKind::Device),
                    format!(r"\\.\{}", name.to_lowercase()),
                    rest,
                )
            } else if let Some(after) = s.strip_prefix(r"\\") {
                let (prefix, rest) = split_unc_server_share(after);
                (Some(SpecialPathKind::Unc), prefix, rest)
            } else if let Some((drive, rest)) = split_windows_drive(&s) {
                (None, drive, rest)
            } else if let Some(rest) = s.strip_prefix('\\') {
                (None, "\\".to_owned(), rest)
            } else {
                (None, String::new(), s.as_str())
            };
        let mut segments = Vec::new();
        Self::push_segments(&mut segments, rest, &['\\'], true);
        Self {
            kind,
            prefix,
            segments,
        }
    }
}

/// Splits `C:\rest` into (`c:\`, `rest`) and drive-relative `C:rest` into (`c:`, `rest`).
fn split_windows_drive(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let letter = (bytes[0] as char).to_ascii_lowercase();
    match s[2..].strip_prefix('\\') {
        Some(rest) => Some((format!("{letter}:\\"), rest)),
        None => Some((format!("{letter}:"), &s[2..])),
    }
}

/// Splits `\server\share\rest` (leading separators optional) into (`\\server\share`, `rest`).
fn split_unc_server_share(s: &str) -> (String, &str) {
    let mut rest = s.trim_start_matches('\\');
    let mut parts = Vec::with_capacity(2);
    while parts.len() < 2 && !rest.is_empty() {
        let (part, tail) = rest.split_once('\\').unwrap_or((rest, ""));
        parts.push(part.to_lowercase());
        rest = tail.trim_start_matches('\\');
    }
    (format!(r"\\{}", parts.join("\\")), rest)
}

/// Why [`check_lexical_containment`] refused a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexicalGateDenial {
    /// A UNC/device/verbatim/automount path outside every root of the same form.
    SpecialForm(SpecialPathKind),
    /// Lexically outside every allowed root.
    OutsideRoots,
}

/// The pre-filesystem gate shared by the read and write checks (TS `isPathInsideAnyRoot(
/// path.resolve(...))`, which runs before any realpath). Pure: it parses strings only, so it
/// can never open a network share, trigger an automount, or touch a device.
///
/// `target` must already be absolute (joined onto the working directory). `roots` are the
/// allowed roots; callers pass both their configured and canonical spellings (roots are
/// trusted configuration, so resolving them is safe).
pub fn check_lexical_containment<S: AsRef<str>>(
    target: &str,
    roots: &[S],
    flavor: PathFlavor,
) -> Result<(), LexicalGateDenial> {
    let target = LexicalPath::parse(target, flavor);
    let roots: Vec<LexicalPath> = roots
        .iter()
        .map(|r| LexicalPath::parse(r.as_ref(), flavor))
        .filter(|r| !r.prefix.is_empty())
        .collect();
    if let Some(kind) = target.kind()
        && !roots
            .iter()
            .any(|root| root.kind().is_some() && target.is_inside(root))
    {
        return Err(LexicalGateDenial::SpecialForm(kind));
    }
    if roots.iter().any(|root| target.is_inside(root)) {
        Ok(())
    } else {
        Err(LexicalGateDenial::OutsideRoots)
    }
}

/// Configured and canonical spellings of `roots` for [`check_lexical_containment`].
pub fn root_spellings(roots: &[PathBuf]) -> Vec<String> {
    let mut out = Vec::with_capacity(roots.len() * 2);
    for root in roots {
        let lexical = normalize_lexical_path(root);
        if lexical.as_os_str().is_empty() {
            continue;
        }
        out.push(lexical.to_string_lossy().into_owned());
        out.push(
            canonicalize_with_missing_tail(&lexical)
                .to_string_lossy()
                .into_owned(),
        );
    }
    out
}

/// Resolves a model- or client-supplied `raw` path against the absolute `base` purely lexically
/// (TS `path.resolve(base, raw)` without the filesystem): a relative `raw` is joined onto
/// `base`, a Windows current-drive-rooted `\x` takes `base`'s drive, a same-drive-relative
/// `C:x` is joined onto a `C:\` base, and every other rooted form (POSIX `/x`, `D:\x`, `D:x`
/// on another drive, UNC, device, verbatim) is returned unchanged for
/// [`check_lexical_containment`] to judge. Feed the result to that gate before any filesystem
/// call on it.
pub fn resolve_lexically(base: &str, raw: &str, flavor: PathFlavor) -> String {
    let parsed = LexicalPath::parse(raw, flavor);
    match flavor {
        PathFlavor::Posix if parsed.prefix.is_empty() => format!("{base}/{raw}"),
        PathFlavor::Posix => raw.to_owned(),
        PathFlavor::Windows => {
            if parsed.prefix.is_empty() {
                return format!("{base}\\{raw}");
            }
            let base_drive = split_windows_drive(&base.replace('/', "\\"))
                .map(|(drive, _)| drive)
                .filter(|drive| drive.ends_with('\\'));
            match base_drive {
                Some(_) if parsed.prefix == "\\" => format!("{}{raw}", &base[..2]),
                Some(drive)
                    if parsed.prefix.len() == 2
                        && parsed.prefix.ends_with(':')
                        && drive.starts_with(&parsed.prefix) =>
                {
                    format!("{base}\\{}", &raw[2..])
                }
                _ => raw.to_owned(),
            }
        }
    }
}

/// Pre-canonicalization gate for an untrusted absolute `target` that must end up inside `root`:
/// whether it is safe to touch the filesystem for `target` at all. Never touches the filesystem
/// for `target`.
///
/// Rejects outright anything whose canonicalization could reach another host or volume: UNC,
/// device, non-drive verbatim and automount paths outside every root spelling of the same form
/// ([`LexicalGateDenial::SpecialForm`]), and paths on a different drive/root prefix than every
/// spelling of `root`. A path on the same volume that merely fails the lexical match is allowed
/// through, because two spellings of one local directory can differ lexically (Windows 8.3 short
/// names such as `RUNNER~1`, case, junctions): the caller's mandatory canonical re-check against
/// the canonical root makes the containment decision and catches symlink escapes.
pub fn passes_pre_canonical_gate(target: &Path, root: &Path) -> bool {
    passes_pre_canonical_gate_with(
        &target.to_string_lossy(),
        &root_spellings(&[root.to_path_buf()]),
        PathFlavor::host(),
    )
}

/// [`passes_pre_canonical_gate`] over explicit root spellings and path flavor (testable for
/// Windows paths on any host).
pub fn passes_pre_canonical_gate_with<S: AsRef<str>>(
    target_raw: &str,
    spellings: &[S],
    flavor: PathFlavor,
) -> bool {
    match check_lexical_containment(target_raw, spellings, flavor) {
        Ok(()) => true,
        Err(LexicalGateDenial::SpecialForm(_)) => false,
        Err(LexicalGateDenial::OutsideRoots) => {
            let target_lexical = LexicalPath::parse(target_raw, flavor);
            target_lexical.kind().is_none()
                && !target_lexical.prefix.is_empty()
                && spellings.iter().any(|root| {
                    let root_lexical = LexicalPath::parse(root.as_ref(), flavor);
                    root_lexical.kind().is_none()
                        && root_lexical
                            .prefix
                            .eq_ignore_ascii_case(&target_lexical.prefix)
                })
        }
    }
}
