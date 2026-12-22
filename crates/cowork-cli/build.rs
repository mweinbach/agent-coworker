use std::env;
use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    // `cowork-server`'s static Swift archive pulls in `@rpath/libswift_Concurrency.dylib`, and
    // Cargo does not propagate a library crate's `rustc-link-arg` to downstream binaries/tests.
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch != "aarch64" {
        return;
    }

    let Some(sdk_path) = command_stdout("xcrun", &["--show-sdk-path"]) else {
        return;
    };
    let fm_framework =
        Path::new(&sdk_path).join("System/Library/Frameworks/FoundationModels.framework");
    if fm_framework.exists() {
        // Weak-link FoundationModels so binaries built on macOS 26+ still launch on macOS 12-15.
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,FoundationModels");
    }
}

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}
