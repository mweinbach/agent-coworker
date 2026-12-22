use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::path::{Component, Path, PathBuf};

use cowork_config::canonicalize_sync;

use crate::policy::{
    SandboxPolicy, WritableRootKind, canonical_tmp_alias, policy_allows_network, scratch_roots,
    tmp_scratch_roots, with_tmp_scratch,
};
use crate::protected_paths::{
    PROTECTED_SUBDIRS, ProtectedMetadataOptions, WorkspaceProtectedPathsCache,
    protected_metadata_paths,
};
use crate::{SandboxCommand, SandboxType, TransformedCommand};

/// Options controlling `build_bwrap_command` (supporting both production self-exec and synthetic tests).
#[derive(Default)]
pub struct BwrapBuildOptions<'a> {
    /// Path to the `cowork-server` binary used inside `bwrap` for `__sandbox-exec --linux-seccomp`.
    /// Defaults to `COWORK_SANDBOX_EXEC_PATH` or `std::env::current_exe()`.
    pub sandbox_exec_path: Option<&'a Path>,
    pub exists: Option<&'a dyn Fn(&Path) -> bool>,
    pub is_directory: Option<&'a dyn Fn(&Path) -> bool>,
    pub cache: Option<&'a WorkspaceProtectedPathsCache>,
    /// Credential paths (e.g. `~/.ssh`, `~/.cowork/auth`, `<ws>/.cowork/auth`) hidden from the
    /// sandboxed process. Applied to every policy, after all other binds, so no writable or
    /// read-only bind can re-expose them: existing directories are masked with an empty
    /// read-only `--tmpfs`, existing files with `--ro-bind /dev/null`; missing paths are skipped.
    pub read_denied_roots: &'a [PathBuf],
}

/// Resolves the `cowork-server` executable path used for `__sandbox-exec --linux-seccomp`.
pub fn resolve_sandbox_exec_binary(explicit: Option<&Path>) -> String {
    if let Some(p) = explicit {
        return p.to_string_lossy().into_owned();
    }
    if let Ok(from_env) = std::env::var("COWORK_SANDBOX_EXEC_PATH") {
        let trimmed = from_env.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "cowork-server".to_owned())
}

/// Builds a Linux `bwrap` command paired with `<self_exe> __sandbox-exec --linux-seccomp`
/// (zero `/usr/bin/python3` dependency).
pub fn build_bwrap_command(
    bwrap_path: &Path,
    inner: &SandboxCommand,
    policy: &SandboxPolicy,
    cwd: &Path,
    opts: BwrapBuildOptions<'_>,
) -> TransformedCommand {
    let custom_predicates = opts.exists.is_some() || opts.is_directory.is_some();
    let default_exists = |p: &Path| std::fs::metadata(p).is_ok();
    let default_is_dir = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_dir());
    let exists_fn = opts.exists.unwrap_or(&default_exists);
    let is_dir_fn = opts.is_directory.unwrap_or(&default_is_dir);

    let mut args: Vec<String> = vec!["--new-session".to_owned(), "--die-with-parent".to_owned()];

    if matches!(policy, SandboxPolicy::DangerFullAccess { .. }) {
        args.extend(["--bind", "/", "/", "--dev", "/dev"].map(str::to_owned));
    } else {
        args.extend(["--ro-bind", "/", "/", "--dev", "/dev"].map(str::to_owned));

        let linux_scratch = scratch_roots(Some("linux"));
        let empty_kinds: HashMap<PathBuf, WritableRootKind> = HashMap::new();
        let (raw_roots, root_kinds, explicit_scan_set): (
            Vec<PathBuf>,
            &HashMap<PathBuf, WritableRootKind>,
            HashSet<PathBuf>,
        ) = match policy {
            SandboxPolicy::ReadOnly { .. } => (Vec::new(), &empty_kinds, HashSet::new()),
            SandboxPolicy::NoProjectWrite { project_roots, .. } => (
                tmp_scratch_roots(project_roots, &linux_scratch),
                &empty_kinds,
                HashSet::new(),
            ),
            SandboxPolicy::WorkspaceWrite {
                writable_roots,
                writable_root_kinds,
                ..
            } => {
                let explicit: HashSet<PathBuf> = writable_roots
                    .iter()
                    .map(|r| {
                        if custom_predicates {
                            r.clone()
                        } else {
                            canonicalize_sync(r)
                        }
                    })
                    .collect();
                (
                    with_tmp_scratch(writable_roots, &linux_scratch),
                    writable_root_kinds,
                    explicit,
                )
            }
            SandboxPolicy::DangerFullAccess { .. } => unreachable!(),
        };

        // Materialize missing hinted targetPaths before canonicalization/sorting, enforcing
        // symlink confinement inside `cwd` and using `O_NOFOLLOW` so a parent symlink cannot
        // redirect host-side creation outside the workspace.
        for r in &raw_roots {
            let resolved_candidate = canonicalize_sync(r);
            let explicit_kind = root_kinds
                .get(r)
                .or_else(|| root_kinds.get(&resolved_candidate))
                .copied();
            if !custom_predicates
                && !exists_fn(r)
                && let Some(kind) = explicit_kind
            {
                materialize_confined_target_path(cwd, r, kind);
            }
        }

        // Mount ancestors before descendants (sorted by canonical component depth, then lexicographically)
        // so nested bind mounts never get masked even when a shorter symlink resolves deeper.
        let mut sorted_roots: Vec<(PathBuf, PathBuf)> = raw_roots
            .into_iter()
            .filter(|r| exists_fn(r))
            .map(|r| {
                let real = if custom_predicates {
                    r.clone()
                } else {
                    canonicalize_sync(&r)
                };
                (r, real)
            })
            .collect();
        sorted_roots.sort_by(|(_, a), (_, b)| {
            a.components()
                .count()
                .cmp(&b.components().count())
                .then_with(|| a.to_string_lossy().cmp(&b.to_string_lossy()))
        });

        let mut seen_writable: HashSet<PathBuf> = HashSet::new();
        let mut bound_dir_roots: Vec<PathBuf> = Vec::new();
        let mut metadata_scan_roots: Vec<PathBuf> = Vec::new();

        for (raw, real) in sorted_roots {
            if !seen_writable.insert(real.clone()) {
                continue;
            }
            let explicit_kind = root_kinds
                .get(&raw)
                .or_else(|| root_kinds.get(&real))
                .copied();
            let real_str = real.to_string_lossy().into_owned();
            args.push("--bind".to_owned());
            args.push(real_str.clone());
            args.push(real_str);

            if explicit_kind != Some(WritableRootKind::File) && is_dir_fn(&real) {
                // Scan/watch nested protected metadata strictly on explicit policy writable roots,
                // never on shared system scratch roots (`/tmp`, `/var/tmp`, `/private/tmp`, etc.)
                // — even when a caller includes a scratch root explicitly in `writable_roots`.
                // Direct `.git`/`.cowork` children on the scratch root itself are still checked
                // via `bound_dir_roots`, and actual workspace directories *inside* `/tmp` (such as
                // `/tmp/my-workspace`) remain recursively scanned.
                if explicit_scan_set.contains(&real)
                    && !is_shared_scratch_root(&real, &linux_scratch, custom_predicates)
                {
                    metadata_scan_roots.push(real.clone());
                }
                bound_dir_roots.push(real);
            }
        }

        let mut seen_ro: HashSet<PathBuf> = HashSet::new();
        // Each target with whether it may be gone by the time bwrap mounts it (see below).
        let mut ro_targets: Vec<(PathBuf, bool)> = Vec::new();
        // `lstat`-based so a symlinked or dangling `.git` / `.cowork` entry is never missed.
        let entry_exists = |p: &Path| {
            if custom_predicates {
                exists_fn(p)
            } else {
                std::fs::symlink_metadata(p).is_ok()
            }
        };
        let mut protect_entry = |entry: PathBuf, may_vanish: bool| {
            for target in protected_entry_ro_targets(&entry, custom_predicates) {
                if seen_ro.insert(target.clone()) {
                    ro_targets.push((target, may_vanish));
                }
            }
        };

        for dir_root in &bound_dir_roots {
            for sub in PROTECTED_SUBDIRS {
                let direct = dir_root.join(sub);
                if entry_exists(&direct) {
                    protect_entry(direct, false);
                }
            }
        }

        if !metadata_scan_roots.is_empty() {
            let protected_paths = protected_metadata_paths(
                &metadata_scan_roots,
                ProtectedMetadataOptions {
                    platform: Some("linux"),
                    exists: opts.exists,
                    is_directory: opts.is_directory,
                    cache: if custom_predicates { None } else { opts.cache },
                },
            );
            for sub in protected_paths {
                protect_entry(sub, true);
            }
        }

        // A root's own `.git` / `.cowork` is bound with `--ro-bind`, which makes bwrap refuse to
        // start when the source is missing. Entries found deeper by the scan use
        // `--ro-bind-try`, which skips a source that no longer exists (for example, a nested
        // checkout inside a workspace deleted between the scan and the mount). A skipped entry
        // is in the same position as one that did not exist when the scan ran.
        for (sub_real, may_vanish) in ro_targets {
            let sub_str = sub_real.to_string_lossy().into_owned();
            args.push(
                if may_vanish {
                    "--ro-bind-try"
                } else {
                    "--ro-bind"
                }
                .to_owned(),
            );
            args.push(sub_str.clone());
            args.push(sub_str);
        }
    }

    // Credential read-deny masks go LAST so neither `--bind / /` (danger-full-access) nor a
    // writable workspace bind followed by `--ro-bind <ws>/.cowork` can re-expose them.
    push_read_deny_masks(
        &mut args,
        opts.read_denied_roots,
        custom_predicates,
        exists_fn,
        is_dir_fn,
    );

    let network_allowed = policy_allows_network(policy);
    args.extend(
        [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--proc",
            "/proc",
        ]
        .map(str::to_owned),
    );
    if !network_allowed {
        args.push("--unshare-net".to_owned());
    }

    let self_exec = resolve_sandbox_exec_binary(opts.sandbox_exec_path);
    args.push("--chdir".to_owned());
    args.push(cwd.to_string_lossy().into_owned());
    args.push("--".to_owned());
    args.push(self_exec);
    args.push("__sandbox-exec".to_owned());
    args.push("--linux-seccomp".to_owned());
    if !network_allowed {
        args.push("--deny-network".to_owned());
    }
    args.push("--".to_owned());
    args.push(inner.file.clone());
    args.extend(inner.args.iter().cloned());

    let mut env = HashMap::new();
    env.insert(
        "COWORK_SANDBOX".to_owned(),
        SandboxType::Bwrap.as_str().to_owned(),
    );
    if !network_allowed {
        env.insert("COWORK_SANDBOX_NETWORK_DISABLED".to_owned(), "1".to_owned());
    }

    TransformedCommand {
        file: bwrap_path.to_string_lossy().into_owned(),
        args,
        env,
        sandbox: SandboxType::Bwrap,
        unsandboxed: false,
    }
}

/// Read-only bind targets protecting one existing `.git` / `.cowork` entry below a writable root.
///
/// A regular file/directory entry is re-bound read-only at its canonical path (a mount point
/// cannot be unlinked or renamed). A symlinked (or dangling) entry cannot be pinned that way:
/// `mount(2)` follows the link, so only its target would be frozen while the link itself stays
/// unlinkable through the writable parent (`rm .git && mkdir -p .git/hooks`). For those, the
/// directory holding the link is re-bound read-only (fail closed) and an existing link target is
/// frozen as well.
fn protected_entry_ro_targets(entry: &Path, custom_predicates: bool) -> Vec<PathBuf> {
    if custom_predicates {
        return vec![entry.to_path_buf()];
    }
    let is_symlink = std::fs::symlink_metadata(entry).is_ok_and(|m| m.file_type().is_symlink());
    if !is_symlink {
        return vec![canonicalize_sync(entry)];
    }
    let mut out = Vec::with_capacity(2);
    if let Some(parent) = entry.parent()
        && parent.is_absolute()
        && parent.parent().is_some()
    {
        out.push(canonicalize_sync(parent));
    }
    let target = canonicalize_sync(entry);
    if target != entry && std::fs::metadata(&target).is_ok() {
        out.push(target);
    }
    out
}

/// Materializes a missing hinted `targetPath` strictly inside `cwd`, verifying that no
/// intermediate directory component is a symbolic link and opening files with `O_NOFOLLOW`.
fn materialize_confined_target_path(cwd: &Path, target: &Path, kind: WritableRootKind) {
    let cwd_canon = canonicalize_sync(cwd);
    if !cwd_canon.is_dir() {
        return;
    }
    let rel = if let Ok(r) = target.strip_prefix(&cwd_canon) {
        r.to_path_buf()
    } else if let Ok(r) = target.strip_prefix(cwd) {
        r.to_path_buf()
    } else {
        return;
    };
    let components: Vec<_> = rel.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return;
    }

    let dir_count = match kind {
        WritableRootKind::File => components.len() - 1,
        WritableRootKind::Directory => components.len(),
    };

    let mut current = cwd_canon.clone();
    for comp in &components[..dir_count] {
        current.push(comp);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(create_err) = std::fs::create_dir(&current)
                    && create_err.kind() != std::io::ErrorKind::AlreadyExists
                {
                    return;
                }
                let Ok(meta) = std::fs::symlink_metadata(&current) else {
                    return;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return;
                }
            }
            Err(_) => return,
        }
        // Resolved the same way as `cwd_canon`: on Windows `std::fs::canonicalize` returns a
        // `\\?\` path, which never starts with the plain form `canonicalize_sync` gives.
        if !canonicalize_sync(&current).starts_with(&cwd_canon) {
            return;
        }
    }

    if kind == WritableRootKind::File {
        let final_path = current.join(components[components.len() - 1]);
        if std::fs::symlink_metadata(&final_path).is_ok() {
            return;
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let _ = opts.open(&final_path);
    }
}

/// Appends `--tmpfs <dir> --remount-ro <dir>` (directories) or `--ro-bind /dev/null <file>`
/// (files) for each existing read-denied root, ancestors first, skipping roots already covered
/// by a masked ancestor.
///
/// For missing (or dangling-symlink) read-denied roots whose parent is an existing `.cowork`
/// directory (e.g. `~/.cowork/auth`, `~/.cowork/config`, `~/.cowork/mobile-pairing`,
/// `<ws>/.cowork/auth`), overlays that `.cowork` parent with a private read-only `--tmpfs`
/// re-binding only pre-existing non-denied siblings so credentials created on the host while a
/// long-running sandboxed command executes never become visible inside the mount namespace.
fn push_read_deny_masks(
    args: &mut Vec<String>,
    read_denied_roots: &[PathBuf],
    custom_predicates: bool,
    exists_fn: &dyn Fn(&Path) -> bool,
    is_dir_fn: &dyn Fn(&Path) -> bool,
) {
    let mut existing_targets: Vec<PathBuf> = Vec::new();
    let mut all_denied_normalized: Vec<PathBuf> = Vec::new();
    let mut missing_cowork_parents: Vec<PathBuf> = Vec::new();

    for r in read_denied_roots {
        if r.as_os_str().is_empty() {
            continue;
        }
        let norm = if custom_predicates {
            r.clone()
        } else {
            canonicalize_sync(r)
        };
        if !norm.is_absolute() || norm.parent().is_none() {
            continue;
        }
        all_denied_normalized.push(norm.clone());
        if r != &norm {
            all_denied_normalized.push(r.clone());
        }

        let is_dangling_or_missing = !exists_fn(r);
        if is_dangling_or_missing {
            if let Some(parent) = r.parent()
                && parent.file_name().is_some_and(|n| n == ".cowork")
                && exists_fn(parent)
                && is_dir_fn(parent)
            {
                let parent_norm = if custom_predicates {
                    parent.to_path_buf()
                } else {
                    canonicalize_sync(parent)
                };
                if parent_norm.is_absolute()
                    && parent_norm.parent().is_some()
                    && !missing_cowork_parents.contains(&parent_norm)
                {
                    missing_cowork_parents.push(parent_norm);
                }
            }
        } else {
            existing_targets.push(norm);
        }
    }

    existing_targets.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    missing_cowork_parents.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });

    // First overlay `.cowork` parent directories that have at least one missing/dangling
    // read-denied child so future credential files created mid-command cannot appear in the
    // container, while preserving pre-existing non-denied siblings (e.g. `skills`, `plugins`).
    let mut masked: Vec<PathBuf> = Vec::new();
    let mut overlaid_parents: Vec<PathBuf> = Vec::new();
    for parent in missing_cowork_parents {
        if overlaid_parents.iter().any(|m| parent.starts_with(m)) {
            continue;
        }
        let parent_str = parent.to_string_lossy().into_owned();
        args.extend(["--tmpfs".to_owned(), parent_str.clone()]);

        let mut rebound_children: HashSet<PathBuf> = HashSet::new();
        if !custom_predicates && let Ok(rd) = std::fs::read_dir(&parent) {
            let mut safe_children: Vec<PathBuf> = Vec::new();
            for entry in rd.flatten() {
                let child = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&child) else {
                    continue;
                };
                let is_symlink = meta.file_type().is_symlink();
                // Skip dangling symlinks.
                if is_symlink && !child.exists() {
                    continue;
                }
                let child_canon = canonicalize_sync(&child);
                // Also skip symlink children pointing to an ancestor of any read-denied root so
                // `--ro-bind-try` cannot alias-mount a directory like `<home>` inside `.cowork`.
                let is_denied = all_denied_normalized.iter().any(|d| {
                    child == *d
                        || child.starts_with(d)
                        || child_canon == *d
                        || child_canon.starts_with(d)
                        || (is_symlink && (d.starts_with(&child_canon) || d.starts_with(&child)))
                });
                if is_denied {
                    continue;
                }
                safe_children.push(child);
            }
            safe_children.sort();
            for child in safe_children {
                let child_str = child.to_string_lossy().into_owned();
                args.extend(["--ro-bind-try".to_owned(), child_str.clone(), child_str]);
                rebound_children.insert(child);
            }
        }

        // Explicitly mask existing denied entries under this overlaid `.cowork` parent (mounted
        // after re-binding `safe_children` and before `--remount-ro`, ancestors first because
        // `existing_targets` is sorted by depth): direct children are always explicitly masked so
        // callers and tests observe them alongside the sealed parent tmpfs, while nested entries
        // (depth >= 2) are masked when their immediate child under `parent` was re-bound and
        // skipped when that child was omitted.
        for target in &existing_targets {
            let Ok(rel) = target.strip_prefix(&parent) else {
                continue;
            };
            let mut comps = rel.components();
            let Some(Component::Normal(first)) = comps.next() else {
                continue;
            };
            let is_direct_child = comps.next().is_none();
            if !is_direct_child && !rebound_children.contains(&parent.join(first)) {
                continue;
            }
            if masked.iter().any(|m| target.starts_with(m)) {
                continue;
            }
            push_single_read_deny_mask(args, target, is_dir_fn);
            masked.push(target.clone());
        }

        args.extend(["--remount-ro".to_owned(), parent_str]);
        overlaid_parents.push(parent);
    }

    for target in existing_targets {
        if overlaid_parents
            .iter()
            .any(|p| target == *p || target.starts_with(p))
        {
            continue;
        }
        if masked.iter().any(|m| target.starts_with(m)) {
            continue;
        }
        push_single_read_deny_mask(args, &target, is_dir_fn);
        masked.push(target);
    }
}

fn push_single_read_deny_mask(
    args: &mut Vec<String>,
    target: &Path,
    is_dir_fn: &dyn Fn(&Path) -> bool,
) {
    let target_str = target.to_string_lossy().into_owned();
    if is_dir_fn(target) {
        args.extend([
            "--tmpfs".to_owned(),
            target_str.clone(),
            "--remount-ro".to_owned(),
            target_str,
        ]);
    } else {
        args.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), target_str]);
    }
}

/// Returns whether `path` is a multi-tenant shared system scratch root (`/tmp`, `/var/tmp`,
/// `/private/tmp`, `/private/var/tmp`, or a platform scratch root's canonical target).
///
/// Shared scratch roots must never be added to `metadata_scan_roots`: recursively walking or
/// watching `/tmp` picks up unrelated processes' temp trees (whose concurrent deletion can race
/// `bwrap`'s `--ro-bind-try`), whereas actual workspace directories *inside* `/tmp` (such as
/// `/tmp/my-workspace`) are NOT shared scratch roots and remain recursively scanned.
fn is_shared_scratch_root(path: &Path, scratch: &[PathBuf], custom_predicates: bool) -> bool {
    let aliased = canonical_tmp_alias(path);
    if aliased == Path::new("/private/tmp") || aliased == Path::new("/private/var/tmp") {
        return true;
    }
    if custom_predicates {
        return scratch.iter().any(|s| canonical_tmp_alias(s) == aliased);
    }
    let mut candidates: Vec<PathBuf> = scratch.to_vec();
    candidates.push(PathBuf::from("/var/tmp"));
    candidates
        .into_iter()
        .any(|s| canonicalize_sync(&s) == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_scratch_root_classifier_matches_shared_dirs_but_not_nested_workspaces() {
        let linux_scratch = scratch_roots(Some("linux"));
        for shared in [
            "/tmp",
            "/tmp/",
            "/private/tmp",
            "/var/tmp",
            "/private/var/tmp",
        ] {
            assert!(
                is_shared_scratch_root(Path::new(shared), &linux_scratch, true),
                "{shared} must be classified as a shared scratch root"
            );
        }
        for workspace in [
            "/tmp/ws-a",
            "/private/tmp/ws-a",
            "/var/tmp/ws-a",
            "/home/user/repo",
        ] {
            assert!(
                !is_shared_scratch_root(Path::new(workspace), &linux_scratch, true),
                "{workspace} must NOT be classified as a shared scratch root"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn explicit_tmp_writable_root_protects_workspace_metadata_without_scanning_siblings() {
        let scratch_base = if cfg!(target_os = "macos") {
            PathBuf::from("/private/tmp")
        } else {
            PathBuf::from("/tmp")
        };
        let holder = tempfile::Builder::new()
            .prefix("cowork-bwrap-tmp-scope-")
            .tempdir_in(&scratch_base)
            .expect("create tempdir in /tmp");
        let root = canonicalize_sync(holder.path());
        let ws_a = root.join("ws-a");
        let ws_b = root.join("ws-b");
        let ws_a_git = ws_a.join(".git");
        let ws_a_nested_git = ws_a.join("sub").join(".git");
        let ws_a_nested_cowork = ws_a.join("pkg").join(".cowork");
        let ws_b_git = ws_b.join(".git");
        let ws_b_cowork = ws_b.join("home").join(".cowork");
        std::fs::create_dir_all(&ws_a_git).unwrap();
        std::fs::create_dir_all(&ws_a_nested_git).unwrap();
        std::fs::create_dir_all(&ws_a_nested_cowork).unwrap();
        std::fs::create_dir_all(&ws_b_git).unwrap();
        std::fs::create_dir_all(&ws_b_cowork).unwrap();

        let policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![ws_a.clone(), PathBuf::from("/tmp")],
            writable_root_kinds: HashMap::new(),
            network: false,
        };
        let cache = WorkspaceProtectedPathsCache::new();
        let cached_cmd = build_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &SandboxCommand::new("/bin/true", Vec::<String>::new()),
            &policy,
            &ws_a,
            BwrapBuildOptions {
                sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
                cache: Some(&cache),
                ..Default::default()
            },
        );
        let uncached_cmd = build_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &SandboxCommand::new("/bin/true", Vec::<String>::new()),
            &policy,
            &ws_a,
            BwrapBuildOptions {
                sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
                ..Default::default()
            },
        );

        let s = |p: &Path| p.to_string_lossy().into_owned();
        let canonical_tmp = canonicalize_sync(Path::new("/tmp"));
        for cmd in [&cached_cmd, &uncached_cmd] {
            let flag_for = |target: &Path| -> Vec<&str> {
                cmd.args
                    .windows(3)
                    .filter(|w| w[1] == s(target) && w[2] == s(target))
                    .map(|w| w[0].as_str())
                    .collect()
            };

            assert_eq!(flag_for(&canonical_tmp), ["--bind"], "{:?}", cmd.args);
            assert_eq!(flag_for(&ws_a), ["--bind"], "{:?}", cmd.args);
            assert_eq!(flag_for(&ws_a_git), ["--ro-bind"], "{:?}", cmd.args);
            assert_eq!(
                flag_for(&ws_a_nested_git),
                ["--ro-bind-try"],
                "{:?}",
                cmd.args
            );
            assert_eq!(
                flag_for(&ws_a_nested_cowork),
                ["--ro-bind-try"],
                "{:?}",
                cmd.args
            );

            for unrelated in [&ws_b, &ws_b_git, &ws_b_cowork] {
                let needle = s(unrelated);
                assert!(
                    !cmd.args.iter().any(|a| a.contains(&needle)),
                    "unrelated sibling path {needle} must not be bound: {:?}",
                    cmd.args
                );
            }
        }
        assert_eq!(
            cache.stats().initial_scans,
            1,
            "cache must scan only ws-a, never shared /tmp"
        );
    }

    #[test]
    fn explicit_tmp_direct_metadata_child_stays_protected_via_bound_dir_roots() {
        let existing: HashSet<PathBuf> = [
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp/.git"),
            PathBuf::from("/tmp/ws-a"),
            PathBuf::from("/tmp/ws-a/.git"),
            PathBuf::from("/tmp/ws-b"),
            PathBuf::from("/tmp/ws-b/.git"),
        ]
        .into_iter()
        .collect();
        let exists = |p: &Path| existing.contains(p);
        let is_dir = |p: &Path| existing.contains(p);

        let policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![PathBuf::from("/tmp/ws-a"), PathBuf::from("/tmp")],
            writable_root_kinds: HashMap::new(),
            network: false,
        };
        let cmd = build_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &SandboxCommand::new("/bin/true", Vec::<String>::new()),
            &policy,
            Path::new("/tmp/ws-a"),
            BwrapBuildOptions {
                sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
                exists: Some(&exists),
                is_directory: Some(&is_dir),
                ..Default::default()
            },
        );
        let tmp_git = Path::new("/tmp")
            .join(".git")
            .to_string_lossy()
            .into_owned();
        let ws_a_git = Path::new("/tmp/ws-a")
            .join(".git")
            .to_string_lossy()
            .into_owned();
        assert!(
            cmd.args
                .windows(3)
                .any(|w| w == ["--ro-bind", tmp_git.as_str(), tmp_git.as_str()]),
            "direct /tmp/.git must remain protected: {:?}",
            cmd.args
        );
        assert!(
            cmd.args
                .windows(3)
                .any(|w| w == ["--ro-bind", ws_a_git.as_str(), ws_a_git.as_str()]),
            "direct /tmp/ws-a/.git must remain protected: {:?}",
            cmd.args
        );
        assert!(
            !cmd.args
                .iter()
                .any(|a| a.replace('\\', "/").contains("/tmp/ws-b")),
            "unrelated /tmp/ws-b must not appear in bwrap args: {:?}",
            cmd.args
        );
    }

    fn arg_pos(args: &[String], window: &[&str]) -> usize {
        args.windows(window.len())
            .position(|w| w.iter().zip(window).all(|(a, b)| a == b))
            .unwrap_or_else(|| panic!("expected {window:?} in bwrap args: {args:?}"))
    }

    #[test]
    fn overlay_masks_nested_denied_paths_and_skips_unrebound_ancestors() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize_sync(tmp.path());
        let home = root.join("home");
        let cowork = home.join(".cowork");
        let skills = cowork.join("skills");
        let secret_dir = skills.join("nested").join("secret_dir");
        let secret_leaf = secret_dir.join("leaf.txt");
        let token_file = skills.join("token.json");
        let auth_dir = cowork.join("auth");
        let auth_inner = auth_dir.join("inner.json");
        let missing_pairing = cowork.join("mobile-pairing");

        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::write(&secret_leaf, "leaf").unwrap();
        std::fs::write(&token_file, "token").unwrap();
        std::fs::create_dir_all(&auth_dir).unwrap();
        std::fs::write(&auth_inner, "inner").unwrap();

        let denied = [
            missing_pairing.clone(),
            secret_leaf.clone(),
            auth_inner.clone(),
            secret_dir.clone(),
            auth_dir.clone(),
            token_file.clone(),
        ];
        let cmd = build_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &SandboxCommand::new("/bin/true", Vec::<String>::new()),
            &SandboxPolicy::ReadOnly { network: true },
            &home,
            BwrapBuildOptions {
                sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
                read_denied_roots: &denied,
                ..Default::default()
            },
        );

        let s = |p: &Path| p.to_string_lossy().into_owned();
        let cowork_s = s(&cowork);
        let skills_s = s(&skills);
        let secret_dir_s = s(&secret_dir);
        let token_s = s(&token_file);
        let auth_s = s(&auth_dir);

        let tmpfs_pos = arg_pos(&cmd.args, &["--tmpfs", &cowork_s]);
        let skills_pos = arg_pos(&cmd.args, &["--ro-bind-try", &skills_s, &skills_s]);
        let secret_pos = arg_pos(
            &cmd.args,
            &["--tmpfs", &secret_dir_s, "--remount-ro", &secret_dir_s],
        );
        let token_pos = arg_pos(&cmd.args, &["--ro-bind", "/dev/null", &token_s]);
        let remount_pos = arg_pos(&cmd.args, &["--remount-ro", &cowork_s]);

        assert!(tmpfs_pos < skills_pos, "{:?}", cmd.args);
        assert!(
            skills_pos < secret_pos && secret_pos < remount_pos,
            "{:?}",
            cmd.args
        );
        assert!(
            skills_pos < token_pos && token_pos < remount_pos,
            "{:?}",
            cmd.args
        );

        assert_eq!(
            cmd.args
                .windows(4)
                .filter(|w| *w == ["--tmpfs", auth_s.as_str(), "--remount-ro", auth_s.as_str()])
                .count(),
            1,
            "{:?}",
            cmd.args
        );
        assert!(
            !cmd.args
                .windows(3)
                .any(|w| w == ["--ro-bind-try", auth_s.as_str(), auth_s.as_str()]),
            "{:?}",
            cmd.args
        );
        for omitted in [&secret_leaf, &auth_inner, &missing_pairing] {
            assert!(
                !cmd.args.contains(&s(omitted)),
                "omitted path {omitted:?} must not appear in args: {:?}",
                cmd.args
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn overlay_skips_symlink_children_pointing_to_denied_ancestors() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize_sync(tmp.path());
        let home = root.join("home");
        let cowork = home.join(".cowork");
        let skills = cowork.join("skills");
        let nested_secret = skills.join("nested").join("secret");
        let ssh = home.join(".ssh");
        let benign = home.join("benign");

        std::fs::create_dir_all(&nested_secret).unwrap();
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(&benign).unwrap();
        std::fs::write(ssh.join("id_rsa"), "secret").unwrap();
        std::fs::write(benign.join("ok.txt"), "ok").unwrap();

        let link_home = cowork.join("link_home");
        let link_skills = cowork.join("link_skills");
        let link_benign = cowork.join("link_benign");
        let link_dangling = cowork.join("link_dangling");
        std::os::unix::fs::symlink(&home, &link_home).unwrap();
        std::os::unix::fs::symlink(&skills, &link_skills).unwrap();
        std::os::unix::fs::symlink(&benign, &link_benign).unwrap();
        std::os::unix::fs::symlink(home.join("does-not-exist"), &link_dangling).unwrap();

        let denied = [
            cowork.join("mobile-pairing"),
            ssh.clone(),
            nested_secret.clone(),
        ];
        let cmd = build_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &SandboxCommand::new("/bin/true", Vec::<String>::new()),
            &SandboxPolicy::ReadOnly { network: true },
            &home,
            BwrapBuildOptions {
                sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
                read_denied_roots: &denied,
                ..Default::default()
            },
        );

        let s = |p: &Path| p.to_string_lossy().into_owned();
        for skipped in [&link_home, &link_skills, &link_dangling] {
            assert!(
                !cmd.args.contains(&s(skipped)),
                "symlink {skipped:?} must not be re-bound: {:?}",
                cmd.args
            );
        }
        let link_benign_s = s(&link_benign);
        let skills_s = s(&skills);
        let nested_s = s(&nested_secret);
        let cowork_s = s(&cowork);
        arg_pos(
            &cmd.args,
            &["--ro-bind-try", &link_benign_s, &link_benign_s],
        );
        let skills_pos = arg_pos(&cmd.args, &["--ro-bind-try", &skills_s, &skills_s]);
        let nested_pos = arg_pos(
            &cmd.args,
            &["--tmpfs", &nested_s, "--remount-ro", &nested_s],
        );
        let remount_pos = arg_pos(&cmd.args, &["--remount-ro", &cowork_s]);
        assert!(
            skills_pos < nested_pos && nested_pos < remount_pos,
            "{:?}",
            cmd.args
        );
    }
}
