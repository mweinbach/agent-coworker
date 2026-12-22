//! `session-backup-workspace-v3` fingerprints use deterministic UTF-8 byte order (`str::cmp`)
//! over directory siblings, replacing the legacy `v2` ICU `localeCompare` ordering.
//!
//! `V3_FINGERPRINT` was computed over the tree [`build_fixture`] creates (same entries, modes, and
//! contents as the legacy `v2` fixture). It exercises sibling UTF-8 byte order, pre-order
//! directory recursion, 3-tuple directory and symlink lines (raw link target, no mode), and the
//! top-level `.ModelScratchpad` exclusion.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use cowork_config::canonicalize_sync;
use cowork_harness::backups::{
    BackupTrigger, WorkspaceBackupManager, compute_workspace_fingerprint,
};
use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const LEGACY_V2_FINGERPRINT: &str =
    "cf87d1d20f94999a7ec78f01f89e35697b8e4c48d330e1b999f8f92897b0fc5e";
const V3_FINGERPRINT: &str = "f1e20d0b4c0a025d29c0d38c391257bbdf8864f2e2832f2558a40f569724fe5b";
const FIVE_FILE_V3_FINGERPRINT: &str =
    "ee8292332e79facc2e7659e45a1afa4fe6055aa61f9752edfc0c8cb150bcbc9f";

fn write(path: &Path, content: &str, mode: u32) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mkdir(path: &Path, mode: u32) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Tree, modes and contents exercising `v3` UTF-8 byte ordering and entry framing.
fn build_fixture(ws: &Path) {
    write(&ws.join("B.txt"), "upper\n", 0o644);
    write(&ws.join("a.txt"), "lower\n", 0o600);
    mkdir(&ws.join("a"), 0o755);
    write(&ws.join("a/z.txt"), "z\n", 0o644);
    symlink("../a.txt", ws.join("a/link")).unwrap();
    write(&ws.join("a-b.txt"), "dash\n", 0o644);
    write(&ws.join("a_b.txt"), "underscore\n", 0o644);
    write(&ws.join("ä.txt"), "umlaut\n", 0o644);
    mkdir(&ws.join("_hidden"), 0o700);
    mkdir(&ws.join("Zeta"), 0o755);
    write(&ws.join("Zeta/10.txt"), "ten\n", 0o644);
    write(&ws.join("Zeta/9.txt"), "nine\n", 0o644);
    fs::set_permissions(ws.join("Zeta"), fs::Permissions::from_mode(0o750)).unwrap();
    symlink("missing/target", ws.join("dangling")).unwrap();
    fs::create_dir(ws.join(".ModelScratchpad")).unwrap();
    fs::write(ws.join(".ModelScratchpad/x.txt"), "ignored\n").unwrap();
}

fn workspace(prefix: &str) -> (TempDir, PathBuf) {
    let guard = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
    let base = canonicalize_sync(guard.path());
    let ws = base.join("ws");
    fs::create_dir(&ws).unwrap();
    (guard, ws)
}

#[test]
fn fingerprint_matches_v3_utf8_byte_order_layout() {
    let (_guard, ws) = workspace("bk-fp-v3-");
    build_fixture(&ws);
    let fp = compute_workspace_fingerprint(&ws).unwrap();
    assert_eq!(fp, V3_FINGERPRINT);
    assert_ne!(fp, LEGACY_V2_FINGERPRINT);

    // Scratchpad contents never affect the fingerprint.
    fs::write(ws.join(".ModelScratchpad/y.txt"), "more\n").unwrap();
    assert_eq!(compute_workspace_fingerprint(&ws).unwrap(), V3_FINGERPRINT);
}

#[test]
fn fingerprint_v3_sorts_siblings_in_exact_utf8_byte_order() {
    let ordered = [
        ("B.txt", "upper\n"),
        ("a-b.txt", "dash\n"),
        ("a.txt", "lower\n"),
        ("a_b.txt", "underscore\n"),
        ("ä.txt", "umlaut\n"),
    ];
    for pair in ordered.windows(2) {
        assert!(
            pair[0].0.as_bytes() < pair[1].0.as_bytes(),
            "{:?} must sort before {:?}",
            pair[0].0,
            pair[1].0
        );
    }

    let mut expected = Sha256::new();
    expected.update(b"session-backup-workspace-v3\n");
    for (name, body) in ordered {
        let digest = HEXLOWER.encode(&Sha256::digest(body.as_bytes()));
        let line = serde_json::to_string(&("file", name, 0o644_u32, digest)).unwrap();
        expected.update(line.as_bytes());
        expected.update(b"\n");
    }
    let expected_hex = HEXLOWER.encode(&expected.finalize());
    assert_eq!(expected_hex, FIVE_FILE_V3_FINGERPRINT);

    let (_guard_a, ws_a) = workspace("bk-fp-ord-a-");
    for (name, body) in ordered.iter().rev() {
        write(&ws_a.join(name), body, 0o644);
    }
    let (_guard_b, ws_b) = workspace("bk-fp-ord-b-");
    for idx in [2, 0, 4, 1, 3] {
        let (name, body) = ordered[idx];
        write(&ws_b.join(name), body, 0o644);
    }

    assert_eq!(compute_workspace_fingerprint(&ws_a).unwrap(), expected_hex);
    assert_eq!(compute_workspace_fingerprint(&ws_b).unwrap(), expected_hex);
}

#[test]
fn checkpoint_dedupes_against_a_recorded_v3_fingerprint() {
    let (guard, ws) = workspace("bk-fp-dedupe-");
    build_fixture(&ws);
    let base = canonicalize_sync(guard.path());
    let manager =
        WorkspaceBackupManager::with_fallback_root(base.join("home/.cowork"), base.join("fb"));
    let state = manager
        .ensure_initial_backup("sess-v3", &ws, None, None, None)
        .unwrap();
    let backup_dir = PathBuf::from(state.backup_directory.unwrap());

    let meta_path = backup_dir.join("metadata.json");
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
    assert_eq!(meta["originalFingerprint"], V3_FINGERPRINT);
    meta["originalFingerprint"] = V3_FINGERPRINT.into();
    for cp in meta["checkpoints"].as_array_mut().unwrap() {
        cp["fingerprint"] = V3_FINGERPRINT.into();
    }
    fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap()).unwrap();

    let state = manager
        .create_checkpoint("sess-v3", &ws, BackupTrigger::Manual, None, None, None)
        .unwrap()
        .unwrap();
    let last = state.checkpoints.last().unwrap();
    assert_eq!(last.id, "cp-0002");
    assert!(
        !last.changed,
        "unchanged workspace must reuse the recorded v3 snapshot"
    );
    assert_eq!(last.patch_bytes, 0);
    assert!(
        !backup_dir.join("checkpoints/cp-0002.tar.gz").exists(),
        "no duplicate archive for an unchanged workspace"
    );
}
