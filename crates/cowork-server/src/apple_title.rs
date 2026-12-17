//! On-device Apple Foundation Models session title generation (macOS 26+ on Apple Silicon).
//!
//! When compiled on an Apple Silicon Mac with the macOS 26+ SDK, `build.rs` links a small
//! weak-linked Swift shim (`native/apple_foundation_title.swift`) directly into `cowork-server`
//! with no subprocess, Node/koffi runtime, or extra dylibs to package. On older SDKs, Intel Macs,
//! Linux, and Windows, this module compiles to a zero-cost stub returning `Unavailable`.

use std::collections::HashMap;

pub const APPLE_FOUNDATION_TITLE_MODEL: &str = "SystemLanguageModel";
pub const APPLE_FOUNDATION_TITLES_ENV: &str = "COWORK_APPLE_FOUNDATION_TITLES";

#[cfg(cowork_has_apple_fm)]
const DEFAULT_WAIT_TIMEOUT_MS: u32 = 10_000;
#[cfg(cowork_has_apple_fm)]
const DEFAULT_GEN_TIMEOUT_MS: u32 = 15_000;
const MAX_QUERY_CHARS: usize = 600;

/// Live availability status reported by Apple's `SystemLanguageModel.default`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppleFoundationAvailability {
    Available,
    AppleIntelligenceNotEnabled,
    DeviceNotEligible,
    ModelNotReady,
    UnsupportedOs,
    Unknown,
}

/// Result of attempting on-device title generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppleTitleAttempt {
    Generated(String),
    Unavailable,
    Failed,
}

/// Returns whether on-device Apple title generation is enabled for this server environment.
///
/// Enabled by default on Apple Silicon Macs with Foundation Models compiled in; set
/// `COWORK_APPLE_FOUNDATION_TITLES=0` (or `false`/`off`/`no`) to disable it.
pub fn is_enabled(env: &HashMap<String, String>) -> bool {
    if !cfg!(cowork_has_apple_fm) {
        return false;
    }
    !matches!(
        env.get(APPLE_FOUNDATION_TITLES_ENV)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("0" | "false" | "off" | "no")
    )
}

/// Probes the current availability of Apple's on-device `SystemLanguageModel`.
pub fn availability() -> AppleFoundationAvailability {
    #[cfg(cowork_has_apple_fm)]
    {
        match unsafe { ffi::cowork_apple_fm_availability() } {
            0 => AppleFoundationAvailability::Available,
            1 => AppleFoundationAvailability::AppleIntelligenceNotEnabled,
            2 => AppleFoundationAvailability::DeviceNotEligible,
            3 => AppleFoundationAvailability::ModelNotReady,
            4 => AppleFoundationAvailability::UnsupportedOs,
            _ => AppleFoundationAvailability::Unknown,
        }
    }
    #[cfg(not(cowork_has_apple_fm))]
    {
        AppleFoundationAvailability::UnsupportedOs
    }
}

/// Generates a concise session title on-device using Apple Foundation Models.
///
/// Runs the synchronous Swift shim on Tokio's blocking pool so the async server runtime is never
/// blocked. Returns `Unavailable` immediately on unsupported hosts or when Apple Intelligence is
/// disabled/ineligible.
pub async fn generate_title(first_user_text: &str) -> AppleTitleAttempt {
    let snippet: String = first_user_text
        .trim()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect();
    if snippet.is_empty() {
        return AppleTitleAttempt::Failed;
    }

    #[cfg(cowork_has_apple_fm)]
    {
        tokio::task::spawn_blocking(move || generate_title_blocking(&snippet))
            .await
            .unwrap_or(AppleTitleAttempt::Failed)
    }
    #[cfg(not(cowork_has_apple_fm))]
    {
        let _ = snippet;
        AppleTitleAttempt::Unavailable
    }
}

#[cfg(cowork_has_apple_fm)]
fn generate_title_blocking(query: &str) -> AppleTitleAttempt {
    use std::ffi::{CStr, CString};

    let Ok(c_query) = CString::new(query.replace('\0', " ")) else {
        return AppleTitleAttempt::Failed;
    };
    let mut status: i32 = 2;
    let ptr = unsafe {
        ffi::cowork_apple_fm_generate_title(
            c_query.as_ptr(),
            DEFAULT_WAIT_TIMEOUT_MS,
            DEFAULT_GEN_TIMEOUT_MS,
            &mut status,
        )
    };
    if ptr.is_null() {
        return match status {
            1 => AppleTitleAttempt::Unavailable,
            _ => AppleTitleAttempt::Failed,
        };
    }
    let raw = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { ffi::cowork_apple_fm_free_string(ptr) };

    match cowork_harness::plain_title(&raw) {
        Some(title) => AppleTitleAttempt::Generated(title),
        None => AppleTitleAttempt::Failed,
    }
}

#[cfg(cowork_has_apple_fm)]
mod ffi {
    use std::ffi::c_char;

    unsafe extern "C" {
        pub fn cowork_apple_fm_availability() -> i32;
        pub fn cowork_apple_fm_generate_title(
            query_utf8: *const c_char,
            wait_timeout_ms: u32,
            gen_timeout_ms: u32,
            out_status: *mut i32,
        ) -> *mut c_char;
        pub fn cowork_apple_fm_free_string(ptr: *mut c_char);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_flag_disables_apple_foundation_titles() {
        let mut env = HashMap::new();
        assert_eq!(is_enabled(&env), cfg!(cowork_has_apple_fm));
        for disabled in ["0", "false", "OFF", " no "] {
            env.insert(APPLE_FOUNDATION_TITLES_ENV.to_owned(), disabled.to_owned());
            assert!(!is_enabled(&env));
        }
    }

    #[tokio::test]
    async fn empty_prompt_returns_failed() {
        assert_eq!(generate_title("   \n  ").await, AppleTitleAttempt::Failed);
    }

    #[cfg(cowork_has_apple_fm)]
    #[tokio::test]
    async fn live_apple_foundation_model_generates_concise_title_when_available() {
        if availability() != AppleFoundationAvailability::Available {
            return;
        }
        let attempt =
            generate_title("Fix parse_thread_id in the SDK so it stops panicking on empty strings")
                .await;
        match attempt {
            AppleTitleAttempt::Generated(title) => {
                assert!(!title.is_empty());
                assert!(title.chars().count() <= 60, "title too long: {title}");
            }
            other => panic!("expected generated title when model is available, got {other:?}"),
        }
    }
}
