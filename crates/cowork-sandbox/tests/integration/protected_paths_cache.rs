#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cowork_config::canonicalize_sync;
use cowork_sandbox::{
    SandboxCapabilities, SandboxCommand, SandboxEnforcement, SandboxManager, SandboxPolicy,
    SandboxType, TransformOptions, WorkspaceProtectedPathsCache,
};

fn canonical_temp_dir(prefix: &str) -> (tempfile::TempDir, PathBuf) {
    // macOS keeps the canonical `/private/tmp` Seatbelt scratch root; other hosts use the
    // platform temp dir (`/tmp` on Linux, `%TEMP%` on Windows).
    let base = if cfg!(target_os = "macos") {
        PathBuf::from("/private/tmp")
    } else {
        std::env::temp_dir()
    };
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&base)
        .expect("create canonical temp dir");
    let canon = canonicalize_sync(dir.path());
    (dir, canon)
}

#[test]
fn linux_protects_exact_metadata_inside_mixed_case_directories() {
    let (_temp, root) = canonical_temp_dir("cowork-cache-case-");
    let mixed = root.join(".GIT");
    let git = mixed.join("submodule").join(".git");
    std::fs::create_dir_all(&git).unwrap();
    let cache = WorkspaceProtectedPathsCache::new();
    let roots = std::slice::from_ref(&root);
    let linux = cache.protected_paths_for_roots(roots, Some("linux"));
    assert!(linux.contains(&git));
    assert!(!linux.contains(&mixed));

    let cowork = mixed.join("project").join(".cowork");
    std::fs::create_dir_all(&cowork).unwrap();
    assert!(cache.wait_for_protected_path(
        roots,
        &cowork,
        true,
        Some("linux"),
        Duration::from_secs(4),
    ));
}

#[test]
fn multi_thousand_file_workspace_avoids_repeated_walks_and_updates_via_notify() {
    let (_tmp, root) = canonical_temp_dir("cowork-cache-scale-");
    let ws = root.join("workspace");
    let outside = root.join("outside-secret");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(ws.join(".cowork")).unwrap();
    std::fs::create_dir_all(outside.join(".git")).unwrap();

    // Populate 60 directories * 40 files = 2,400 files + initial nested submodule `.git` file
    // and case-variant `.CoWoRk` directory.
    for d in 0..60 {
        let dir = ws.join("packages").join(format!("pkg-{d:03}")).join("src");
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..40 {
            std::fs::write(dir.join(format!("mod_{f:02}.ts")), "export const x = 1;\n").unwrap();
        }
    }
    let submod_git_file = ws.join("packages").join("pkg-001").join(".git");
    std::fs::write(&submod_git_file, "gitdir: ../../.git/modules/pkg-001\n").unwrap();
    let case_cowork_dir = ws.join("packages").join("pkg-002").join(".CoWoRk");
    std::fs::create_dir_all(&case_cowork_dir).unwrap();

    #[cfg(unix)]
    {
        // Symlink escaping outside workspace MUST NEVER be traversed.
        std::os::unix::fs::symlink(&outside, ws.join("symlink-escape")).unwrap();
    }

    let cache = Arc::new(WorkspaceProtectedPathsCache::new());
    let manager = SandboxManager::with_cache(Arc::clone(&cache));
    let policy = SandboxPolicy::WorkspaceWrite {
        writable_roots: vec![ws.clone()],
        writable_root_kinds: Default::default(),
        network: true,
    };
    let seatbelt_caps = SandboxCapabilities {
        backend: SandboxType::Seatbelt,
        bwrap_path: None,
        enforcement: SandboxEnforcement::FULL,
        warning: None,
        windows_supports_deny_paths: false,
        windows_supports_ingress_host_loopback_allow: false,
    };

    // 1. First command populates the cache once via `ignore::WalkBuilder`.
    let inner = SandboxCommand::new("/bin/bash", ["-c", "echo warm"]);
    let (first_cmd, _, _) = manager.transform_with_options(
        &inner,
        &policy,
        &ws,
        TransformOptions {
            platform: Some("darwin"),
            capabilities: Some(&seatbelt_caps),
            ..Default::default()
        },
    );
    let after_first = cache.stats();
    assert_eq!(after_first.initial_scans, 1);
    assert!(after_first.dirs_walked >= 60);
    assert!(
        first_cmd
            .args
            .iter()
            .any(|a| a.ends_with(&submod_git_file.to_string_lossy().into_owned())),
        "submodule .git file must be excluded"
    );
    assert!(
        first_cmd
            .args
            .iter()
            .any(|a| a.ends_with(&case_cowork_dir.to_string_lossy().into_owned())),
        "case-variant .CoWoRk dir must be excluded on darwin"
    );
    assert!(
        !first_cmd.args.iter().any(|a| a.contains("outside-secret")),
        "external symlink target must never appear in exclusions"
    );

    // 2. 25 subsequent command transforms never re-walk the workspace.
    for i in 0..25 {
        let step_cmd = SandboxCommand::new("/bin/bash", ["-c", &format!("echo step-{i}")]);
        let _ = manager.transform_with_options(
            &step_cmd,
            &policy,
            &ws,
            TransformOptions {
                platform: Some("darwin"),
                capabilities: Some(&seatbelt_caps),
                ..Default::default()
            },
        );
    }
    let after_repeats = cache.stats();
    assert_eq!(after_repeats.initial_scans, 1);
    // macOS FSEvents can deliver a late `Create` for something made during setup (e.g. the
    // `.CoWoRk` dir), which costs a small subtree scan. That is fine; what must never happen is a
    // full-workspace re-walk, so the extra walking must stay well below one full scan.
    let no_rewalk = |walked: usize| walked - after_first.dirs_walked < after_first.dirs_walked / 2;
    let repeat_walks = after_repeats.dirs_walked - after_first.dirs_walked;
    assert!(
        no_rewalk(after_repeats.dirs_walked),
        "repeated sandbox command builds must never re-walk the workspace \
         (first scan walked {} dirs, repeats walked {repeat_walks} more)",
        after_first.dirs_walked
    );
    assert!(after_repeats.cache_hits >= 25);

    // 3. Querying a subdirectory inside an already-cached workspace (`ws/packages/pkg-001`) AND
    //    querying Linux case-sensitive mode also perform ZERO additional walks!
    let linux_paths = cache.protected_paths_for_roots(std::slice::from_ref(&ws), Some("linux"));
    assert!(linux_paths.contains(&submod_git_file));
    assert!(
        !linux_paths.contains(&case_cowork_dir),
        "Linux case-sensitive query must ignore .CoWoRk while sharing the single cached entry"
    );
    let sub_paths =
        cache.protected_paths_for_roots(&[ws.join("packages").join("pkg-001")], Some("darwin"));
    assert_eq!(sub_paths, vec![submod_git_file.clone()]);
    assert!(no_rewalk(cache.stats().dirs_walked));

    // 4. Live `notify` update: create a brand-new nested worktree `.git` dir & `.cowork` dir,
    //    verify `notify` picks them up without a full-workspace re-scan (`initial_scans == 1`)!
    let live_wt_git = ws
        .join("packages")
        .join("pkg-010")
        .join("worktree-a")
        .join(".git");
    let live_wt_cowork = ws
        .join("packages")
        .join("pkg-010")
        .join("worktree-a")
        .join(".cowork");
    std::fs::create_dir_all(&live_wt_git).unwrap();
    std::fs::create_dir_all(&live_wt_cowork).unwrap();

    assert!(
        cache.wait_for_protected_path(
            std::slice::from_ref(&ws),
            &live_wt_git,
            true,
            Some("darwin"),
            Duration::from_secs(4),
        ),
        "notify watcher did not surface newly created nested .git directory within 4s"
    );
    assert!(
        cache.wait_for_protected_path(
            std::slice::from_ref(&ws),
            &live_wt_cowork,
            true,
            Some("darwin"),
            Duration::from_secs(4),
        ),
        "notify watcher did not surface newly created nested .cowork directory within 4s"
    );
    assert_eq!(
        cache.stats().initial_scans,
        1,
        "live notify updates must maintain cache incrementally without full-workspace rescans"
    );

    // 5. Removing the nested `.cowork` directory prunes it cleanly via `notify`.
    std::fs::remove_dir_all(&live_wt_cowork).unwrap();
    assert!(
        cache.wait_for_protected_path(
            std::slice::from_ref(&ws),
            &live_wt_cowork,
            false,
            Some("darwin"),
            Duration::from_secs(4),
        ),
        "notify watcher did not prune removed nested .cowork directory within 4s"
    );
}

// POSIX-only: exercises the `/tmp` (Linux) and `/tmp` + `/private/tmp` (macOS) scratch roots.
#[cfg(unix)]
#[test]
fn non_tmp_workspace_never_scans_or_watches_tmp_scratch_roots_in_seatbelt_or_bwrap() {
    // Use a directory outside `/tmp` and `/private/tmp` so `with_tmp_scratch` appends the host
    // scratch roots (`/tmp` and `/private/tmp` on macOS, `/tmp` on Linux).
    let non_tmp_base = if cfg!(target_os = "macos") {
        PathBuf::from("/private/var/tmp")
    } else {
        PathBuf::from("/var/tmp")
    };
    let non_tmp_holder = tempfile::Builder::new()
        .prefix("cowork-non-tmp-ws-")
        .tempdir_in(&non_tmp_base)
        .expect("create non-tmp workspace holder");
    let ws = canonicalize_sync(non_tmp_holder.path()).join("project");
    std::fs::create_dir_all(ws.join("packages").join("sub").join(".git")).unwrap();

    // Plant a sentinel `.git` inside `/private/tmp` (or `/tmp`) to prove scratch roots
    // are NEVER walked or watched by `protected_metadata_paths`.
    let (_tmp_sentinel_holder, tmp_sentinel_root) = canonical_temp_dir("cowork-tmp-sentinel-");
    let tmp_sentinel_git = tmp_sentinel_root.join("nested-in-tmp").join(".git");
    std::fs::create_dir_all(&tmp_sentinel_git).unwrap();

    let inner = SandboxCommand::new("/bin/bash", ["-c", "echo check"]);
    let ww_policy = SandboxPolicy::WorkspaceWrite {
        writable_roots: vec![ws.clone()],
        writable_root_kinds: Default::default(),
        network: false,
    };

    // 1. Seatbelt (macOS host scratch roots): `/tmp` / `/private/tmp` must be granted as scratch
    //    WRITABLE_ROOT_*, while `cache` scans ONLY `ws` (`initial_scans == 1`) and never walks
    //    `/private/tmp`.
    #[cfg(target_os = "macos")]
    {
        let sb_cache = WorkspaceProtectedPathsCache::new();
        let sb_cmd =
            cowork_sandbox::build_seatbelt_command_with_cache(&inner, &ww_policy, Some(&sb_cache));
        assert_eq!(
            sb_cmd.env.get("COWORK_SANDBOX").map(String::as_str),
            Some("macos-seatbelt")
        );
        assert!(
            sb_cmd
                .args
                .iter()
                .any(|a| a.starts_with("-DWRITABLE_ROOT_") && a.ends_with("=/private/tmp")),
            "expected /private/tmp scratch root in Seatbelt writable roots: {:?}",
            sb_cmd.args
        );
        assert_eq!(
            sb_cache.stats().initial_scans,
            1,
            "Seatbelt must scan ONLY explicit workspace writable_roots, never /private/tmp scratch"
        );
        assert!(
            !sb_cmd
                .args
                .iter()
                .any(|a| a.contains(&tmp_sentinel_git.to_string_lossy().into_owned())),
            "Seatbelt must not walk /private/tmp and pick up unrelated nested .git directories"
        );
    }

    // 2. bwrap: `/tmp` scratch is bound writable, while `cache` scans ONLY `ws` (`initial_scans == 1`).
    let bw_cache = WorkspaceProtectedPathsCache::new();
    let bw_cmd = cowork_sandbox::build_bwrap_command(
        Path::new("/usr/bin/bwrap"),
        &inner,
        &ww_policy,
        &ws,
        cowork_sandbox::BwrapBuildOptions {
            sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
            exists: None,
            is_directory: None,
            cache: Some(&bw_cache),
            ..Default::default()
        },
    );
    assert_eq!(
        bw_cmd.env.get("COWORK_SANDBOX").map(String::as_str),
        Some("linux-bwrap")
    );
    // The bwrap argv is built from the host's canonical scratch root, which is
    // `/private/tmp` when this command-construction check runs on macOS.
    let scratch_root = if cfg!(target_os = "macos") {
        "/private/tmp"
    } else {
        "/tmp"
    };
    assert!(
        bw_cmd
            .args
            .windows(3)
            .any(|w| w[0] == "--bind" && w[1] == scratch_root && w[2] == scratch_root),
        "expected {scratch_root} scratch root bound writable in bwrap: {:?}",
        bw_cmd.args
    );
    assert_eq!(
        bw_cache.stats().initial_scans,
        1,
        "bwrap must scan ONLY explicit workspace writable_roots, never /tmp scratch"
    );
    assert!(
        !bw_cmd
            .args
            .iter()
            .any(|a| a.contains(&tmp_sentinel_git.to_string_lossy().into_owned())),
        "bwrap must not walk /tmp and --ro-bind unrelated nested .git directories"
    );

    // 3. NoProjectWrite: zero explicit writable_roots -> `initial_scans == 0` in both Seatbelt and bwrap!
    let npw_policy = SandboxPolicy::NoProjectWrite {
        project_roots: vec![ws.clone()],
        network: false,
    };
    let npw_cache = WorkspaceProtectedPathsCache::new();
    let _ =
        cowork_sandbox::build_seatbelt_command_with_cache(&inner, &npw_policy, Some(&npw_cache));
    let _ = cowork_sandbox::build_bwrap_command(
        Path::new("/usr/bin/bwrap"),
        &inner,
        &npw_policy,
        &ws,
        cowork_sandbox::BwrapBuildOptions {
            sandbox_exec_path: Some(Path::new("/opt/cowork/bin/cowork-server")),
            exists: None,
            is_directory: None,
            cache: Some(&npw_cache),
            ..Default::default()
        },
    );
    assert_eq!(
        npw_cache.stats().initial_scans,
        0,
        "NoProjectWrite has only scratch roots and must perform ZERO protected-metadata scans"
    );
}

/// An install or a checkout creates thousands of directories between two sandboxed commands.
/// The cache is shared by every workspace in the process, so the next command anywhere pays for
/// draining those events: it must cost about one walk of the changed workspace, not one walk per
/// event.
#[test]
fn a_burst_of_new_directories_costs_a_rescan_not_a_walk_per_event() {
    const TREES: usize = 1000;
    let (_tmp, root) = canonical_temp_dir("cowork-cache-burst-");
    let (_other_tmp, other_root) = canonical_temp_dir("cowork-cache-burst-other-");
    let cache = WorkspaceProtectedPathsCache::new();
    let roots = std::slice::from_ref(&root);
    assert!(cache.protected_paths_for_roots(roots, None).is_empty());

    for i in 0..TREES {
        std::fs::create_dir_all(root.join(format!("pkg{i}/src/nested"))).unwrap();
    }
    let git = root.join("pkg777/src/nested/.git");
    std::fs::create_dir_all(&git).unwrap();
    let total_dirs = TREES * 3 + 1;

    // Let the OS deliver the whole burst, as it has by the time the next command runs.
    std::thread::sleep(Duration::from_millis(1500));

    let before = cache.stats();
    // A command in an unrelated workspace drains the same events.
    let _ = cache.protected_paths_for_roots(std::slice::from_ref(&other_root), None);
    assert!(
        cache.wait_for_protected_path(roots, &git, true, None, Duration::from_secs(20)),
        "a .git created during the burst must end up protected"
    );
    let after = cache.stats();
    let scans = after.event_scans - before.event_scans;
    let walked = after.dirs_walked - before.dirs_walked;
    assert!(
        scans <= 60,
        "draining a burst of {total_dirs} new directories started {scans} walks"
    );
    assert!(
        walked <= total_dirs * 4,
        "draining a burst of {total_dirs} new directories walked {walked} directories"
    );
}

/// A sandboxed command must not wait on a host that is slow to start watching its workspace:
/// past the attach timeout the answer comes from a plain walk, still complete, and the root is
/// simply not cached yet.
#[test]
fn a_slow_watcher_attach_falls_back_to_a_plain_walk() {
    let (_tmp, root) = canonical_temp_dir("cowork-cache-slow-attach-");
    let git = root.join("vendor").join("lib").join(".git");
    std::fs::create_dir_all(&git).unwrap();
    // No attach finishes in zero time, so every query takes the fallback.
    let cache = WorkspaceProtectedPathsCache::with_watch_attach_timeout(Duration::ZERO);
    let roots = std::slice::from_ref(&root);

    assert_eq!(
        cache.protected_paths_for_roots(roots, None),
        vec![git.clone()]
    );
    let cowork = root.join("pkg").join(".cowork");
    std::fs::create_dir_all(&cowork).unwrap();
    let mut second = cache.protected_paths_for_roots(roots, None);
    second.sort();
    assert_eq!(second, vec![cowork, git]);

    let stats = cache.stats();
    assert_eq!(stats.cache_hits, 0, "an unwatched root must not be cached");
    assert_eq!(stats.initial_scans, 2, "each query walks an unwatched root");
}
