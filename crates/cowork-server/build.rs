use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(cowork_has_apple_fm)");
    println!("cargo::rustc-check-cfg=cfg(cowork_has_wkwebview)");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    println!("cargo:rerun-if-changed=native/apple_foundation_title.swift");
    println!("cargo:rerun-if-changed=native/html_preview_macos.m");

    let Some(sdk_path) = command_stdout("xcrun", &["--show-sdk-path"]) else {
        return;
    };

    build_wkwebview_preview(&target_arch, &sdk_path);

    if target_arch != "aarch64" {
        return;
    }
    let fm_framework =
        Path::new(&sdk_path).join("System/Library/Frameworks/FoundationModels.framework");
    if !fm_framework.exists() {
        // CI runners on macOS 15 lack the macOS 26+ FoundationModels SDK.
        return;
    }

    let Some(swiftc) = command_stdout("xcrun", &["--find", "swiftc"]) else {
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let src = Path::new("native/apple_foundation_title.swift");
    let lib_path = out_dir.join("libcowork_apple_fm.a");

    if !is_archive_fresh(&lib_path, &[src, Path::new("build.rs")]) {
        let status = Command::new(&swiftc)
            .args([
                "-emit-library",
                "-static",
                "-parse-as-library",
                "-O",
                "-sdk",
            ])
            .arg(&sdk_path)
            .args(["-target", "arm64-apple-macosx12.0", "-o"])
            .arg(&lib_path)
            .arg(src)
            .status()
            .expect("failed to invoke swiftc");
        assert!(
            status.success(),
            "swiftc failed to build native/apple_foundation_title.swift"
        );
    }

    println!("cargo:rustc-cfg=cowork_has_apple_fm");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=cowork_apple_fm");

    if let Some(info_json) = command_stdout(
        &swiftc,
        &["-print-target-info", "-target", "arm64-apple-macosx12.0"],
    ) && let Some(paths_start) = info_json.find("\"runtimeLibraryPaths\"")
        && let Some(arr_start) = info_json[paths_start..].find('[')
        && let Some(arr_end) = info_json[paths_start + arr_start..].find(']')
    {
        let arr = &info_json[paths_start + arr_start + 1..paths_start + arr_start + arr_end];
        for raw in arr.split(',') {
            let trimmed = raw.trim().trim_matches('"');
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                println!("cargo:rustc-link-search=native={trimmed}");
            }
        }
    }

    // Weak-link FoundationModels so binaries compiled on macOS 26/27 still launch on macOS 12–15.
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,FoundationModels");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

fn build_wkwebview_preview(target_arch: &str, sdk_path: &str) {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let src = Path::new("native/html_preview_macos.m");
    let obj_path = out_dir.join("html_preview_macos.o");
    let lib_path = out_dir.join("libcowork_html_preview.a");
    if !is_archive_fresh(&lib_path, &[src, Path::new("build.rs")]) {
        let Some(clang) = command_stdout("xcrun", &["--find", "clang"]) else {
            return;
        };
        let Some(ar) = command_stdout("xcrun", &["--find", "ar"]) else {
            return;
        };
        let arch = if target_arch == "aarch64" {
            "arm64"
        } else {
            target_arch
        };
        let status = Command::new(&clang)
            .args(["-fobjc-arc", "-O2", "-arch", arch, "-isysroot"])
            .arg(sdk_path)
            .args(["-mmacosx-version-min=12.0", "-c"])
            .arg(src)
            .arg("-o")
            .arg(&obj_path)
            .status()
            .expect("failed to invoke clang");
        assert!(
            status.success(),
            "clang failed to compile native/html_preview_macos.m"
        );
        let status = Command::new(&ar)
            .env("ZERO_AR_DATE", "1")
            .args(["rcs"])
            .arg(&lib_path)
            .arg(&obj_path)
            .status()
            .expect("failed to invoke ar");
        assert!(
            status.success(),
            "ar failed to pack libcowork_html_preview.a"
        );
    }
    println!("cargo:rustc-cfg=cowork_has_wkwebview");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=cowork_html_preview");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
}

fn is_archive_fresh(archive: &Path, inputs: &[&Path]) -> bool {
    let Ok(archive_meta) = fs::metadata(archive) else {
        return false;
    };
    if archive_meta.len() == 0 {
        return false;
    }
    let Ok(archive_mtime) = archive_meta.modified() else {
        return false;
    };
    inputs.iter().all(|input| {
        fs::metadata(input)
            .and_then(|meta| meta.modified())
            .is_ok_and(|mtime| mtime < archive_mtime)
    })
}

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}
