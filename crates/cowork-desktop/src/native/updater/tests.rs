use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune_update::engine::UpdateEngine;
use rune_update::machine::{Target, View};
use rune_update::model::{Checksum, InstallKind, TargetArch, TargetOs, TargetPlatform};
use rune_update::packaging::manifest::{
    ManifestBuildInput, TargetArtifactInput, build_and_sign_manifest,
};
use rune_update::platform::{Platform, Report, StageStep};
use rune_update::service::Progress;
use rune_update::store::MemoryUpdateStore;
use rune_update::transport::{HttpRequest, HttpResponse, Transport, TransportError};
use rune_update::trust::public_key_from_secret;

use super::*;

const SEED: [u8; 32] = [7u8; 32];
const FEED_URL: &str = "https://updates.example.test/latest.json";

fn pubkey_b64(seed: &[u8; 32]) -> String {
    BASE64_STANDARD.encode(&public_key_from_secret(seed))
}

fn packaged_config() -> UpdaterConfig {
    UpdaterConfig {
        is_packaged: true,
        current_version: "1.0.0".to_string(),
        feed_url: FEED_URL.to_string(),
        pubkey: Some(pubkey_b64(&SEED)),
        startup_delay: Duration::from_secs(3600),
        poll_interval: Duration::from_secs(3600),
        ..UpdaterConfig::from_build_env(true)
    }
}

fn ctx(current: &str) -> ViewContext<'_> {
    ViewContext {
        current_version: current,
        packaged: true,
        disabled_reason: None,
        not_published: false,
        notes: None,
        bytes_per_second: None,
    }
}

fn noop_emit() -> Arc<dyn Fn(StoreEvent) + Send + Sync> {
    Arc::new(|_| {})
}

#[test]
fn initial_state_requires_packaged_build_and_valid_key() {
    let mut cfg = packaged_config();
    cfg.is_packaged = false;
    let state = compute_initial_state(&cfg);
    assert_eq!(state.status, "disabled");
    assert_eq!(state.notes.as_deref(), Some(DISABLED_UNPACKAGED_REASON));
    assert!(!state.packaged);

    let mut cfg = packaged_config();
    cfg.pubkey = None;
    assert_eq!(
        compute_initial_state(&cfg).notes.as_deref(),
        Some(DISABLED_NO_PUBKEY_REASON)
    );

    cfg.pubkey = Some("not base64!".to_string());
    assert_eq!(
        compute_initial_state(&cfg).notes.as_deref(),
        Some(DISABLED_BAD_PUBKEY_REASON)
    );

    cfg.pubkey = Some(BASE64_STANDARD.encode(&[1u8; 16]));
    assert_eq!(
        compute_initial_state(&cfg).notes.as_deref(),
        Some(DISABLED_BAD_PUBKEY_REASON)
    );

    let state = compute_initial_state(&packaged_config());
    assert_eq!(state.status, "idle");
    assert_eq!(state.current_version, "1.0.0");
    assert!(state.packaged);
}

#[test]
fn decode_public_key_accepts_padded_base64_with_whitespace() {
    let key = public_key_from_secret(&SEED);
    let raw = format!("  {}\n", BASE64_STANDARD.encode(&key));
    assert_eq!(decode_public_key(&raw), Some(key));
    assert_eq!(decode_public_key(""), None);
}

#[test]
fn version_banner_matches_linux_stager_format() {
    assert_eq!(version_banner("1.4.0"), "cowork 1.4.0 (stable)");
}

#[test]
fn rune_config_pins_identity_and_trust() {
    let rc = rune_config(&packaged_config(), public_key_from_secret(&SEED));
    assert_eq!(rc.app_slug, APP_SLUG);
    assert_eq!(rc.bundle_id, BUNDLE_ID);
    assert_eq!(rc.feed_channel, FEED_CHANNEL);
    assert!(!rc.prewarm);
    assert!(!rc.install_on_quit);
    assert!(rc.trust.enforce_monotonic_sequence);
    assert_eq!(rc.trust.signature_mode, SignatureMode::Required);
    assert_eq!(
        rc.trust.ed25519_public_keys,
        vec![public_key_from_secret(&SEED)]
    );
    assert!(
        rc.excluded_sibling_binaries
            .iter()
            .any(|b| b == "cowork-server")
    );
}

#[test]
fn map_view_covers_every_status() {
    assert_eq!(map_view(&View::Starting, None, ctx("1.0.0")).status, "idle");
    assert_eq!(map_view(&View::Idle, None, ctx("1.0.0")).status, "idle");
    assert_eq!(
        map_view(&View::Checking, None, ctx("1.0.0")).status,
        "checking"
    );

    let up = map_view(&View::UpToDate, None, ctx("1.0.0"));
    assert_eq!(up.status, "up-to-date");
    assert_eq!(up.version.as_deref(), Some("1.0.0"));

    let unpublished = map_view(
        &View::UpToDate,
        None,
        ViewContext {
            not_published: true,
            ..ctx("1.0.0")
        },
    );
    assert_eq!(unpublished.status, "disabled");
    assert_eq!(
        unpublished.notes.as_deref(),
        Some(DISABLED_MISSING_FEED_REASON)
    );

    let disabled = map_view(&View::Disabled, None, ctx("1.0.0"));
    assert_eq!(disabled.status, "disabled");
    assert_eq!(
        disabled.notes.as_deref(),
        Some(DISABLED_UNSUPPORTED_INSTALL_REASON)
    );

    let progress = Progress {
        step: StageStep::Downloading { delta: false },
        downloaded: 25,
        total: 100,
    };
    let downloading = map_view(
        &View::Downloading("1.1.0".into()),
        Some(progress),
        ViewContext {
            notes: Some("Fixes".into()),
            bytes_per_second: Some(512),
            ..ctx("1.0.0")
        },
    );
    assert_eq!(downloading.status, "downloading");
    assert_eq!(downloading.available_version.as_deref(), Some("1.1.0"));
    assert_eq!(downloading.download_progress, Some(25.0));
    assert_eq!(downloading.downloaded_bytes, Some(25));
    assert_eq!(downloading.total_bytes, Some(100));
    assert_eq!(downloading.bytes_per_second, Some(512));
    assert_eq!(downloading.notes.as_deref(), Some("Fixes"));

    let ready = map_view(&View::Ready("1.1.0".into()), None, ctx("1.0.0"));
    assert_eq!(ready.status, "downloaded");
    assert_eq!(ready.version.as_deref(), Some("1.1.0"));
    assert_eq!(ready.download_progress, Some(100.0));
    assert_eq!(
        map_view(&View::Installed("1.1.0".into()), None, ctx("1.0.0")).status,
        "downloaded"
    );
    assert_eq!(
        map_view(&View::DownloadRequired("1.1.0".into()), None, ctx("1.0.0")).status,
        "available"
    );
    assert_eq!(
        map_view(&View::Installing("1.1.0".into()), None, ctx("1.0.0")).status,
        "installing"
    );

    let error = map_view(
        &View::Error("fetch https://x.test/a?token=secret failed".into()),
        None,
        ctx("1.0.0"),
    );
    assert_eq!(error.status, "error");
    assert!(!error.error.unwrap_or_default().contains("secret"));
}

#[test]
fn release_notes_are_trimmed_and_capped() {
    assert_eq!(sanitize_release_notes(Some("   ")), None);
    assert_eq!(sanitize_release_notes(None), None);
    let long = "x".repeat(MAX_RELEASE_NOTES_CHARS + 50);
    assert_eq!(
        sanitize_release_notes(Some(&long)).map(|n| n.len()),
        Some(MAX_RELEASE_NOTES_CHARS)
    );
}

/// Serves fixed responses by URL and counts requests.
struct MockTransport {
    routes: Vec<(String, u16, Vec<u8>)>,
    hits: AtomicUsize,
}

impl MockTransport {
    fn new(routes: Vec<(&str, u16, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Self {
            routes: routes
                .into_iter()
                .map(|(u, s, b)| (u.to_string(), s, b))
                .collect(),
            hits: AtomicUsize::new(0),
        })
    }
}

impl Transport for MockTransport {
    fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        let (_, status, body) = self
            .routes
            .iter()
            .find(|(url, _, _)| *url == req.url)
            .cloned()
            .unwrap_or((req.url.clone(), 404, Vec::new()));
        Ok(HttpResponse {
            status,
            headers: Vec::new(),
            body: Box::new(Cursor::new(body)),
        })
    }
}

fn mac_platform() -> TargetPlatform {
    TargetPlatform {
        os: TargetOs::Macos,
        arch: TargetArch::Aarch64,
        install: InstallKind::MacosApp,
    }
}

fn signed_manifest(target_key: &str, seed: &[u8; 32]) -> String {
    let input = ManifestBuildInput {
        app: FEED_APP.to_string(),
        artifact: FEED_ARTIFACT.to_string(),
        channel: FEED_CHANNEL.to_string(),
        sequence: 1_700_000_000,
        version: "1.1.0".to_string(),
        rollout_percent: 100,
        required: false,
        notes: Some("  Faster startup.  ".to_string()),
        targets: vec![TargetArtifactInput {
            target_key: target_key.to_string(),
            url: "https://github.com/mweinbach/agent-coworker/releases/download/v1.1.0/Cowork.app.tar.zst"
                .to_string(),
            size: 1234,
            checksum: Checksum::from_hex_sha256(&"ab".repeat(32)).expect("checksum"),
            patches: Vec::new(),
        }],
    };
    build_and_sign_manifest(&input, Some(seed)).expect("manifest")
}

fn engine_with(transport: Arc<dyn Transport>) -> (UpdateEngine, Arc<FeedInfo>) {
    let info = Arc::new(FeedInfo::default());
    let feed: Arc<dyn Feed> = Arc::new(CoworkFeed {
        inner: StaticJsonFeed::new(FEED_URL).with_expected_identity(
            FEED_APP,
            FEED_ARTIFACT,
            FEED_CHANNEL,
        ),
        info: info.clone(),
    });
    let rc = rune_config(&packaged_config(), public_key_from_secret(&SEED));
    let engine = UpdateEngine::new(rc, feed, transport, Arc::new(MemoryUpdateStore::default()));
    (engine, info)
}

#[test]
fn signed_manifest_is_accepted_and_notes_recorded() {
    let key = mac_platform().target_key();
    let body = signed_manifest(key, &SEED).into_bytes();
    let (engine, info) = engine_with(MockTransport::new(vec![(FEED_URL, 200, body)]));
    let outcome = engine
        .check_feed(mac_platform(), &[key])
        .expect("signed manifest verifies");
    match outcome {
        FeedOutcome::Available(candidate) => assert_eq!(candidate.offer.version, "1.1.0"),
        other => panic!("expected an available update, got {other:?}"),
    }
    assert!(!info.not_published.load(Ordering::Acquire));
    assert_eq!(info.notes_for("1.1.0").as_deref(), Some("Faster startup."));
    assert_eq!(info.notes_for("1.2.0"), None);
}

#[test]
fn manifest_signed_with_another_key_is_rejected() {
    let key = mac_platform().target_key();
    let body = signed_manifest(key, &[9u8; 32]).into_bytes();
    let (engine, _) = engine_with(MockTransport::new(vec![(FEED_URL, 200, body)]));
    assert!(engine.check_feed(mac_platform(), &[key]).is_err());
}

#[test]
fn missing_feed_or_platform_entry_reads_as_not_published() {
    let (engine, info) = engine_with(MockTransport::new(Vec::new()));
    let outcome = engine
        .check_feed(mac_platform(), &[mac_platform().target_key()])
        .expect("404 is not an error");
    assert_eq!(outcome, FeedOutcome::UpToDate);
    assert!(info.not_published.load(Ordering::Acquire));

    let body = signed_manifest("windows-x86_64", &SEED).into_bytes();
    let (engine, info) = engine_with(MockTransport::new(vec![(FEED_URL, 200, body)]));
    let outcome = engine
        .check_feed(mac_platform(), &[mac_platform().target_key()])
        .expect("missing target is not an error");
    assert_eq!(outcome, FeedOutcome::UpToDate);
    assert!(info.not_published.load(Ordering::Acquire));
}

#[test]
fn server_errors_still_surface() {
    let (engine, info) = engine_with(MockTransport::new(vec![(FEED_URL, 503, Vec::new())]));
    assert!(
        engine
            .check_feed(mac_platform(), &[mac_platform().target_key()])
            .is_err()
    );
    assert!(!info.not_published.load(Ordering::Acquire));
}

/// Stand-in OS backend: offers 2.0.0, "downloads" it in two steps, and records installs.
struct FakePlatform {
    events: Arc<Mutex<Vec<UpdaterState>>>,
    installs: AtomicUsize,
    fail_install: bool,
}

impl Platform for FakePlatform {
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn check(&self) -> Result<Option<Target>, String> {
        // A real check takes a while. One that is over at once can hide the "checking" state.
        wait_for("the check to show", || {
            let events = self.events.lock().unwrap();
            events.iter().any(|s| s.status == "checking")
        });
        Ok(Some(Target::Restart("2.0.0".to_string())))
    }
    fn stage(&self, report: Report<'_>) -> Result<(), String> {
        report(StageStep::Downloading { delta: false }, 50, 100);
        report(StageStep::Downloading { delta: false }, 100, 100);
        Ok(())
    }
    fn install(&self) -> Result<(), String> {
        self.installs.fetch_add(1, Ordering::SeqCst);
        if self.fail_install {
            Err("swap failed".to_string())
        } else {
            Ok(())
        }
    }
}

struct Harness {
    service: DesktopUpdaterService,
    platform: Arc<FakePlatform>,
    events: Arc<Mutex<Vec<UpdaterState>>>,
    quits: Arc<AtomicUsize>,
    cancels: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn harness(fail_install: bool, consent: Option<bool>) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Mutex::new(Vec::new()));
    let platform = Arc::new(FakePlatform {
        events: events.clone(),
        installs: AtomicUsize::new(0),
        fail_install,
    });
    let quits = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));

    let mut cfg = packaged_config();
    cfg.updates_dir = Some(dir.path().join("updates"));
    cfg.current_exe = Some(dir.path().join("cowork-desktop"));
    cfg.transport = Some(MockTransport::new(Vec::new()));
    let factory_platform = platform.clone();
    cfg.platform_factory = Some(Arc::new(move |_deps| {
        Some(factory_platform.clone() as Arc<dyn Platform>)
    }));
    let q = quits.clone();
    cfg.request_quit = Some(Arc::new(move || {
        q.fetch_add(1, Ordering::SeqCst);
    }));
    let c = cancels.clone();
    cfg.cancel_quit = Some(Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    if let Some(approve) = consent {
        cfg.request_consent = Some(Arc::new(move |reply| reply(approve)));
    }

    let sink = events.clone();
    let emit: Arc<dyn Fn(StoreEvent) + Send + Sync> = Arc::new(move |event| {
        if let StoreEvent::UpdaterChanged(state) = event {
            sink.lock().unwrap().push(state);
        }
    });
    let service = DesktopUpdaterService::with_config(cfg, None, emit);
    service.start();
    Harness {
        service,
        platform,
        events,
        quits,
        cancels,
        _dir: dir,
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn check_download_and_restart_hands_off_then_quits() {
    let h = harness(false, None);
    wait_for("service start", || h.service.get_state().status == "idle");

    h.service.check_for_updates();
    wait_for("staged update", || {
        h.service.get_state().status == "downloaded"
    });
    let ready = h.service.get_state();
    assert_eq!(ready.available_version.as_deref(), Some("2.0.0"));
    assert!(
        h.events
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.status == "checking")
    );

    h.service.quit_and_install();
    wait_for("quit after handoff", || h.quits.load(Ordering::SeqCst) == 1);
    assert_eq!(h.platform.installs.load(Ordering::SeqCst), 1);
    assert_eq!(h.cancels.load(Ordering::SeqCst), 0);
    h.service.dispose();
}

#[test]
fn declined_quit_consent_keeps_the_update_ready() {
    let h = harness(false, Some(false));
    h.service.check_for_updates();
    wait_for("staged update", || {
        h.service.get_state().status == "downloaded"
    });
    h.service.quit_and_install();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(h.platform.installs.load(Ordering::SeqCst), 0);
    assert_eq!(h.quits.load(Ordering::SeqCst), 0);
    assert_eq!(h.service.get_state().status, "downloaded");
    h.service.dispose();
}

#[test]
fn failed_install_releases_quit_consent() {
    let h = harness(true, Some(true));
    h.service.check_for_updates();
    wait_for("staged update", || {
        h.service.get_state().status == "downloaded"
    });
    h.service.quit_and_install();
    wait_for("consent released", || h.cancels.load(Ordering::SeqCst) == 1);
    assert_eq!(h.platform.installs.load(Ordering::SeqCst), 1);
    assert_eq!(h.quits.load(Ordering::SeqCst), 0);
    h.service.dispose();
}

#[test]
fn quit_and_install_without_a_staged_update_does_nothing() {
    let h = harness(false, None);
    wait_for("service start", || h.service.get_state().status == "idle");
    h.service.quit_and_install();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(h.platform.installs.load(Ordering::SeqCst), 0);
    h.service.dispose();
}

#[test]
fn unsupported_install_is_disabled_with_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = packaged_config();
    cfg.updates_dir = Some(dir.path().join("updates"));
    cfg.current_exe = Some(dir.path().join("cowork-desktop"));
    cfg.transport = Some(MockTransport::new(Vec::new()));
    cfg.platform_factory = Some(Arc::new(|_deps| None));
    let service = DesktopUpdaterService::with_config(cfg, None, noop_emit());
    service.start();
    wait_for("disabled state", || {
        service.get_state().status == "disabled"
    });
    assert_eq!(
        service.get_state().notes.as_deref(),
        Some(DISABLED_UNSUPPORTED_INSTALL_REASON)
    );
    service.dispose();
}

#[test]
fn unpackaged_service_never_starts_rune_update() {
    let mut cfg = packaged_config();
    cfg.is_packaged = false;
    let service = DesktopUpdaterService::with_config(cfg, None, noop_emit());
    service.start();
    service.check_for_updates();
    service.download_update();
    service.quit_and_install();
    let state = service.get_state();
    assert_eq!(state.status, "disabled");
    assert_eq!(state.notes.as_deref(), Some(DISABLED_UNPACKAGED_REASON));
    service.dispose();
}
