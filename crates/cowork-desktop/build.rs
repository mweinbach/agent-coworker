use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    // Other build-time config vars are read solely via `option_env!` in `src/` and
    // tracked automatically by rustc/Cargo dep-info; only `COWORK_APP_VERSION` is read here.
    println!("cargo:rerun-if-env-changed=COWORK_APP_VERSION");
    println!("cargo::rustc-check-cfg=cfg(cowork_has_wkwebview)");
    println!("cargo::rustc-check-cfg=cfg(cowork_has_webview)");
    println!("cargo:rerun-if-changed=packaging/Packager.toml");

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let version = resolve_build_app_version(&manifest_dir);
    println!("cargo:rustc-env=COWORK_DESKTOP_VERSION={version}");

    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            embed_macos_info_plist(&version);
            build_macos_wkwebview();
        }
        Ok("windows") => {
            println!("cargo:rustc-cfg=cowork_has_webview");
        }
        _ => {}
    }
}

fn build_macos_wkwebview() {
    use std::process::Command;

    println!("cargo:rerun-if-changed=native/html_render_macos.m");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let src = Path::new("native/html_render_macos.m");
    let obj = out_dir.join("html_render_macos.o");
    let lib = out_dir.join("libcowork_html_render.a");

    if !is_archive_fresh(&lib, &[src, Path::new("build.rs")]) {
        let run_stdout = |prog: &str, args: &[&str]| -> Option<String> {
            let out = Command::new(prog).args(args).output().ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let Some(sdk_path) = run_stdout("xcrun", &["--show-sdk-path"]) else {
            return;
        };
        let Some(clang) = run_stdout("xcrun", &["--find", "clang"]) else {
            return;
        };
        let Some(ar) = run_stdout("xcrun", &["--find", "ar"]) else {
            return;
        };
        let target_arch =
            env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "aarch64".to_owned());
        let arch = if target_arch == "aarch64" {
            "arm64"
        } else {
            target_arch.as_str()
        };

        let status = Command::new(&clang)
            .args(["-fobjc-arc", "-O2", "-arch", arch, "-isysroot"])
            .arg(&sdk_path)
            .args(["-mmacosx-version-min=12.0", "-c"])
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .status()
            .expect("failed to invoke clang");
        assert!(
            status.success(),
            "clang failed to compile native/html_render_macos.m"
        );
        let status = Command::new(&ar)
            .env("ZERO_AR_DATE", "1")
            .args(["rcs"])
            .arg(&lib)
            .arg(&obj)
            .status()
            .expect("failed to invoke ar");
        assert!(
            status.success(),
            "ar failed to pack libcowork_html_render.a"
        );
    }

    println!("cargo:rustc-cfg=cowork_has_wkwebview");
    println!("cargo:rustc-cfg=cowork_has_webview");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=cowork_html_render");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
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

fn normalize_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(['v', 'V'])
        .filter(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
        .unwrap_or(trimmed);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn read_packager_toml_version(manifest_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(manifest_dir.join("packaging").join("Packager.toml")).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            break;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "version" {
            continue;
        }
        let value = value.trim();
        let unquoted = if let Some(rest) = value.strip_prefix('"') {
            rest.split_once('"')?.0
        } else if let Some(rest) = value.strip_prefix('\'') {
            rest.split_once('\'')?.0
        } else {
            value.split('#').next()?.trim()
        };
        if let Some(normalized) = normalize_version(unquoted) {
            return Some(normalized);
        }
    }
    None
}

fn resolve_build_app_version(manifest_dir: &Path) -> String {
    env::var("COWORK_APP_VERSION")
        .ok()
        .and_then(|raw| normalize_version(&raw))
        .or_else(|| read_packager_toml_version(manifest_dir))
        .or_else(|| {
            env::var("CARGO_PKG_VERSION")
                .ok()
                .and_then(|raw| normalize_version(&raw))
        })
        .unwrap_or_else(|| "0.0.0".to_string())
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn embed_macos_info_plist(version: &str) {
    let escaped_version = xml_escape(version);

    let plist = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "  <key>CFBundleIdentifier</key>\n",
            "  <string>com.cowork.desktop</string>\n",
            "  <key>CFBundleName</key>\n",
            "  <string>Cowork</string>\n",
            "  <key>CFBundleDisplayName</key>\n",
            "  <string>Cowork</string>\n",
            "  <key>CFBundleShortVersionString</key>\n",
            "  <string>{ver}</string>\n",
            "  <key>CFBundleVersion</key>\n",
            "  <string>{ver}</string>\n",
            "</dict>\n",
            "</plist>\n"
        ),
        ver = escaped_version
    );

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"));
    let plist_path = out_dir.join("Info.plist");
    if fs::read(&plist_path).ok().as_deref() != Some(plist.as_bytes()) {
        fs::write(&plist_path, plist.as_bytes()).expect("failed to write macOS Info.plist");
    }

    let plist_arg = plist_path
        .to_str()
        .expect("OUT_DIR Info.plist path must be valid UTF-8");
    for arg in [
        "-Xlinker",
        "-sectcreate",
        "-Xlinker",
        "__TEXT",
        "-Xlinker",
        "__info_plist",
        "-Xlinker",
        plist_arg,
    ] {
        println!("cargo:rustc-link-arg-bin=cowork-desktop={arg}");
    }
}
