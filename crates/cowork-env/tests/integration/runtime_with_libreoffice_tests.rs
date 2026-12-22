//! Signed runtimes published with LibreOffice and Poppler stay installable and usable: their files
//! are verified and kept on disk, but Cowork never runs them or exposes their paths. Later runtimes
//! do not have these files at all.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aws_lc_rs::signature::Ed25519KeyPair;
use cowork_env::installer::skip_runtime_executable_probe;
use cowork_env::{
    EnsureRuntimeOptions, PreparedRuntime, RuntimeInstallOptions, RuntimePackId, ShellEnvOptions,
    TrustedKeyRing, build_canonical_shell_env, build_signed_v2_pack_tar_zst_fixture,
    ensure_cowork_runtime_ready, install_v1_zip_runtime, install_v2_pack_set, resolve_host_asset,
    runtime_root_dir, seal_tree_readonly, unseal_tree_for_removal, verify_installed_runtime,
};
use data_encoding::{BASE64, HEXLOWER};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::runtime_packs_and_uv::{
    build_exact_published_ts_v1_zip, build_published_v1_zip, canonical_temp_dir,
    populate_full_runtime_staging, test_keypair,
};

const VERSION: &str = "2026-06-22";

const LIBREOFFICE_PACK_FILES: [&str; 3] = [
    "dependencies/bin/soffice",
    "dependencies/libreoffice/program/soffice",
    "dependencies/poppler/bin/pdftoppm",
];

fn libreoffice_provided_paths() -> Value {
    json!({
        "libreOffice": "dependencies/libreoffice",
        "libreOfficeBinary": "dependencies/libreoffice/program/soffice",
        "soffice": "dependencies/bin/soffice",
        "popplerBin": "dependencies/poppler/bin",
        "pdftoppm": "dependencies/poppler/bin/pdftoppm",
    })
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    trusted_keys: TrustedKeyRing,
}

impl Fixture {
    fn new() -> Self {
        let (tmp, root) = canonical_temp_dir("cowork-old-runtime-");
        let (_, _, trusted_keys) = test_keypair();
        Self {
            home: root.join("home"),
            root,
            _tmp: tmp,
            trusted_keys,
        }
    }

    fn opts(&self) -> RuntimeInstallOptions {
        RuntimeInstallOptions {
            homedir: self.home.clone(),
            trusted_keys: self.trusted_keys.clone(),
            expected_version: Some(VERSION.to_owned()),
            expected_archive_sha256: None,
            force: false,
            keep_versions: 2,
            on_progress: None,
        }
    }

    fn published_v1_zip(&self) -> PathBuf {
        let (key_id, signing_key, _) = test_keypair();
        let zip = self.root.join("cowork-runtime.zip");
        build_exact_published_ts_v1_zip(
            &zip,
            VERSION,
            &resolve_host_asset().unwrap(),
            &key_id,
            &signing_key,
        );
        zip
    }

    fn core_and_python_packs(&self) -> [(RuntimePackId, PathBuf); 2] {
        let (key_id, signing_key, _) = test_keypair();
        let staging = self.root.join("staging");
        populate_full_runtime_staging(&staging);
        [RuntimePackId::Core, RuntimePackId::PythonWheels].map(|pack_id| {
            let archive = self.root.join(format!("{pack_id}.tar.zst"));
            build_signed_v2_pack_tar_zst_fixture(
                &staging,
                pack_id,
                VERSION,
                &resolve_host_asset().unwrap(),
                &key_id,
                &signing_key,
                &archive,
            )
            .unwrap();
            (pack_id, archive)
        })
    }

    /// Writes the files of a signed `libreoffice` pack as the old pack builder laid them out.
    fn write_libreoffice_pack(&self) -> PathBuf {
        let (key_id, signing_key, _) = test_keypair();
        let asset = resolve_host_asset().unwrap();
        let dir = self.root.join("libreoffice-pack");
        for rel in LIBREOFFICE_PACK_FILES {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "#!/bin/bash\nexit 1\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        write_json(
            &dir.join("pack.json"),
            &json!({
                "schemaVersion": 2,
                "packId": "libreoffice",
                "version": VERSION,
                "platform": cowork_sandbox::host_platform(),
                "arch": cowork_sandbox::host_arch(),
                "asset": asset,
                "createdAt": "2026-06-22T00:00:00Z",
                "components": {},
                "providedPaths": libreoffice_provided_paths(),
                "trustedSymlinks": [],
            }),
        );
        let files: Vec<Value> = LIBREOFFICE_PACK_FILES
            .iter()
            .chain(&["pack.json"])
            .map(|rel| {
                let bytes = std::fs::read(dir.join(rel)).unwrap();
                json!({
                    "path": rel,
                    "kind": "file",
                    "size": bytes.len(),
                    "sha256": HEXLOWER.encode(&Sha256::digest(&bytes)),
                })
            })
            .collect();
        write_json(
            &dir.join("pack-integrity.json"),
            &json!({
                "schemaVersion": 2,
                "algorithm": "Ed25519",
                "keyId": key_id,
                "runtimeVersion": VERSION,
                "asset": asset,
                "packId": "libreoffice",
                "files": files,
                "components": {},
                "entrypoints": {},
            }),
        );
        let signature = Ed25519KeyPair::from_seed_unchecked(&signing_key)
            .unwrap()
            .sign(&std::fs::read(dir.join("pack-integrity.json")).unwrap());
        write_json(
            &dir.join("pack-integrity.sig"),
            &json!({
                "schemaVersion": 1,
                "algorithm": "Ed25519",
                "keyId": key_id,
                "signature": BASE64.encode(signature.as_ref()),
            }),
        );
        dir
    }

    /// An installed three-pack runtime, as composed by earlier versions of the installer.
    fn install_old_three_pack_runtime(&self) -> PathBuf {
        let _probe = skip_runtime_executable_probe(&self.home);
        let packs = self.core_and_python_packs();
        let runtime_dir = install_v2_pack_set(&as_refs(&packs), &self.opts())
            .unwrap()
            .root_dir;
        unseal_tree_for_removal(&runtime_dir).unwrap();

        let pack = self.write_libreoffice_pack();
        for rel in LIBREOFFICE_PACK_FILES {
            let dst = runtime_dir.join(rel);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(pack.join(rel), dst).unwrap();
        }
        let metadata = runtime_dir.join(".packs/libreoffice");
        std::fs::create_dir_all(&metadata).unwrap();
        for name in ["pack.json", "pack-integrity.json", "pack-integrity.sig"] {
            std::fs::copy(pack.join(name), metadata.join(name)).unwrap();
        }
        edit_json(&runtime_dir.join("runtime.json"), |manifest| {
            manifest["installedPacks"]
                .as_array_mut()
                .unwrap()
                .push(json!("libreoffice"));
            for (key, value) in libreoffice_provided_paths().as_object().unwrap() {
                manifest["paths"][key] = value.clone();
            }
        });
        seal_tree_readonly(&runtime_dir).unwrap();
        runtime_dir
    }
}

fn as_refs(packs: &[(RuntimePackId, PathBuf)]) -> Vec<(RuntimePackId, &Path)> {
    packs
        .iter()
        .map(|(id, path)| (*id, path.as_path()))
        .collect()
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// Rewrites a file of a sealed runtime, keeping its mode.
fn rewrite_sealed(path: &Path, content: &[u8]) {
    let mode = std::fs::metadata(path).unwrap().permissions();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, mode).unwrap();
}

fn edit_json(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    change(&mut value);
    rewrite_sealed(path, &serde_json::to_vec_pretty(&value).unwrap());
}

fn assert_libreoffice_is_not_exposed(runtime: &PreparedRuntime) {
    let base_env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
    for sandboxed in [false, true] {
        let env = build_canonical_shell_env(ShellEnvOptions {
            base_env: &base_env,
            runtime: Some(runtime),
            uv_env: None,
            extra_env: None,
            platform: cowork_sandbox::host_platform(),
            sandboxed,
            cowork_home: None,
        });
        assert!(env.contains_key("COWORK_RUNTIME_NODE"));
        for (key, value) in &env {
            let entry = format!("{key}={value}").to_lowercase();
            for name in ["soffice", "libreoffice", "poppler", "pdftoppm", "pdfinfo"] {
                assert!(!entry.contains(name), "{entry} exposes {name}");
            }
        }
    }
}

#[test]
fn published_v1_runtime_with_libreoffice_installs_without_running_or_exposing_it() {
    let fx = Fixture::new();
    // The default executable checks run here, and the bundled `soffice` always fails.
    let installed = install_v1_zip_runtime(&fx.published_v1_zip(), &fx.opts()).unwrap();
    assert_libreoffice_is_not_exposed(&installed);

    // The one signature covers these files, so they stay on disk and stay verified.
    let soffice = installed.root_dir.join("dependencies/bin/soffice");
    assert!(soffice.is_file());
    verify_installed_runtime(&installed.root_dir, &fx.trusted_keys, true).unwrap();
    rewrite_sealed(&soffice, b"#!/bin/bash\nexit 0\n");
    verify_installed_runtime(&installed.root_dir, &fx.trusted_keys, true)
        .expect_err("a changed LibreOffice file must be rejected");
}

#[test]
fn published_v1_runtime_without_libreoffice_installs() {
    let fx = Fixture::new();
    let (key_id, signing_key, _) = test_keypair();
    let zip = fx.root.join("cowork-runtime.zip");
    build_published_v1_zip(
        &zip,
        VERSION,
        &resolve_host_asset().unwrap(),
        &key_id,
        &signing_key,
        false,
    );
    let installed = install_v1_zip_runtime(&zip, &fx.opts()).unwrap();
    assert_libreoffice_is_not_exposed(&installed);
    assert!(!installed.root_dir.join("dependencies/bin/soffice").exists());
    verify_installed_runtime(&installed.root_dir, &fx.trusted_keys, true).unwrap();
}

#[test]
fn v2_pack_set_with_libreoffice_installs_without_that_pack() {
    let fx = Fixture::new();
    let _probe = skip_runtime_executable_probe(&fx.home);
    let libreoffice_pack = fx.root.join("libreoffice.tar.zst");
    let encoder = rune_zstd::Encoder::new(std::fs::File::create(&libreoffice_pack).unwrap(), 1);
    let mut tar = tar::Builder::new(encoder);
    tar.append_dir_all(".", fx.write_libreoffice_pack())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    let libreoffice = (RuntimePackId::LibreOffice, libreoffice_pack.as_path());

    install_v2_pack_set(&[libreoffice], &fx.opts())
        .expect_err("a libreoffice pack alone installs nothing");
    assert!(!runtime_root_dir(&fx.home).join(VERSION).exists());

    let packs = fx.core_and_python_packs();
    let mut set = as_refs(&packs);
    set.push(libreoffice);
    let installed = install_v2_pack_set(&set, &fx.opts()).unwrap();
    assert_eq!(installed.installed_packs, ["core", "python-wheels"]);
    assert_libreoffice_is_not_exposed(&installed);
    for rel in LIBREOFFICE_PACK_FILES.iter().chain(&[".packs/libreoffice"]) {
        assert!(!installed.root_dir.join(rel).exists(), "{rel}");
    }
    let manifest = std::fs::read_to_string(installed.root_dir.join("runtime.json")).unwrap();
    assert!(!manifest.to_lowercase().contains("office"), "{manifest}");
}

#[tokio::test]
async fn installed_v2_runtime_with_libreoffice_is_reused_and_left_intact() {
    let fx = Fixture::new();
    let runtime_dir = fx.install_old_three_pack_runtime();

    let ready = ensure_cowork_runtime_ready(EnsureRuntimeOptions {
        homedir: fx.home.clone(),
        env: HashMap::from([
            ("COWORK_RUNTIME_ALLOW_NETWORK".to_owned(), "0".to_owned()),
            ("COWORK_RUNTIME_VERSION".to_owned(), VERSION.to_owned()),
        ]),
        trusted_keys: fx.trusted_keys.clone(),
        on_progress: None,
    })
    .await
    .unwrap();
    assert_eq!(ready.root_dir, runtime_dir);
    assert_eq!(ready.installed_packs, ["core", "python-wheels"]);
    assert_libreoffice_is_not_exposed(&ready);

    verify_installed_runtime(&runtime_dir, &fx.trusted_keys, true).unwrap();
    for rel in LIBREOFFICE_PACK_FILES
        .iter()
        .chain(&[".packs/libreoffice/pack.json"])
    {
        assert!(runtime_dir.join(rel).is_file(), "{rel}");
    }
}

#[test]
fn installed_v2_libreoffice_pack_is_verified_as_strictly_as_the_others() {
    let fx = Fixture::new();
    let runtime_dir = fx.install_old_three_pack_runtime();
    let assert_rejected_after = |rel: &str, change: &dyn Fn(&mut Value)| {
        let path = runtime_dir.join(rel);
        let original = std::fs::read(&path).unwrap();
        if rel.ends_with("soffice") {
            rewrite_sealed(&path, b"#!/bin/bash\nexit 0\n");
        } else {
            edit_json(&path, change);
        }
        verify_installed_runtime(&runtime_dir, &fx.trusted_keys, true)
            .expect_err(&format!("{rel} was changed"));
        rewrite_sealed(&path, &original);
        verify_installed_runtime(&runtime_dir, &fx.trusted_keys, true).unwrap();
    };

    assert_rejected_after("dependencies/bin/soffice", &|_| {});
    assert_rejected_after(".packs/libreoffice/pack.json", &|pack| {
        pack["providedPaths"]["soffice"] = json!("dependencies/bin/uv");
    });
    assert_rejected_after(".packs/libreoffice/pack-integrity.json", &|integrity| {
        integrity["files"].as_array_mut().unwrap().pop();
    });
    assert_rejected_after(".packs/libreoffice/pack-integrity.sig", &|signature| {
        signature["signature"] = json!(BASE64.encode(&[0_u8; 64]));
    });
    assert_rejected_after("runtime.json", &|manifest| {
        manifest["paths"]["soffice"] = json!("dependencies/bin/uv");
    });
    // Dropping the pack from the unsigned list leaves its files unexplained.
    assert_rejected_after("runtime.json", &|manifest| {
        manifest["installedPacks"].as_array_mut().unwrap().pop();
    });
}
