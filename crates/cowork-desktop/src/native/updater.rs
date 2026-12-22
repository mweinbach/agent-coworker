//! Desktop auto-updater built on Anomaly's `rune-update`.
//!
//! `rune-update` owns the hard parts: fetching the signed `schema: 1` feed, verifying every
//! target's Ed25519 signature and monotonic `sequence`, streaming and unpacking the `.tar.zst`
//! payload into a private staging area, and handing off to an out-of-process `--apply-update`
//! supervisor that swaps the install once this process exits and relaunches the new build.
//!
//! This module adapts it to Cowork:
//! - gates updates behind packaged builds with a compiled-in public key (`COWORK_UPDATER_PUBKEY`);
//! - polls the feed 10 seconds after launch and every 6 hours;
//! - maps a missing feed (HTTP 404, or no entry for this platform) to `"disabled"` so builds
//!   without a published release stay quiet instead of showing an error;
//! - turns `rune-update` snapshots into [`UpdaterState`] events for the settings page and banner,
//!   desktop notifications, and product analytics;
//! - routes the restart through Rune's quit consent (`QuitReason::Update`) so unsaved work is
//!   still guarded, then quits once the supervisor has taken over.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use data_encoding::BASE64 as BASE64_STANDARD;
use rune_update::config::UpdaterConfig as RuneUpdaterConfig;
use rune_update::feed::{CheckCtx, Feed, FeedOutcome, StaticJsonFeed};
use rune_update::hooks::{ProfileLease, UpdateHooks};
use rune_update::machine::View;
use rune_update::model::{BuildChannel, UpdateError};
use rune_update::platform::Platform;
use rune_update::service::{Progress, QuitDecision, QuitRequester, Ticket, UpdaterService};
use rune_update::store::{FileUpdateStore, UpdateStore};
use rune_update::transport::{Transport, UreqTransport};
use rune_update::trust::{MacTeamPolicy, SignatureMode, TrustPolicy, WindowsPublisherPolicy};
use serde_json::json;

use crate::actions::StoreEvent;
use crate::state::UpdaterState;

use super::local_logs::{LocalLogger, strip_url_secrets};
use super::notifications::DesktopNotificationService;
use super::product_analytics::ProductAnalyticsService;
use super::resolve_desktop_app_version;
use super::shell_ops::open_external_url_os;

/// Official GitHub releases landing page opened by "View release notes".
pub const RELEASE_NOTES_URL: &str = "https://github.com/mweinbach/agent-coworker/releases/latest";

/// Default signed feed published by release CI (`rune-update` `schema: 1` format).
pub const DEFAULT_UPDATE_FEED_URL: &str =
    "https://github.com/mweinbach/agent-coworker/releases/latest/download/latest.json";

/// Manifest identity every target signature covers; must match `cowork-release`.
pub const FEED_APP: &str = "cowork";
pub const FEED_ARTIFACT: &str = "desktop";
pub const FEED_CHANNEL: &str = "stable";

/// Product identity shared with `packaging/Packager.toml`.
const APP_NAME: &str = "Cowork";
const APP_SLUG: &str = "cowork";
const BUNDLE_ID: &str = "com.cowork.desktop";
/// Binary inside the AppImage (`usr/bin/<name>`).
#[cfg(target_os = "linux")]
const LINUX_INNER_BINARY: &str = "cowork-desktop";
/// Sidecars that live next to the app and must never be swept as stray GUI processes.
const SIDECAR_BINARIES: &[&str] = &["cowork-server", "cowork-server.exe"];

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(10);
const AUTOMATIC_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const SPEED_SAMPLE_MIN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_RELEASE_NOTES_CHARS: usize = 8 * 1024;

const DISABLED_UNPACKAGED_REASON: &str = "Updates are only available in packaged builds.";
const DISABLED_NO_PUBKEY_REASON: &str =
    "Auto-updates are unavailable because no signing public key is configured.";
const DISABLED_BAD_PUBKEY_REASON: &str =
    "Auto-updates are unavailable because the signing public key is invalid.";
const DISABLED_MISSING_FEED_REASON: &str =
    "Updates are unavailable for this platform because no update feed is published.";
#[cfg(target_os = "linux")]
const DISABLED_UNSUPPORTED_INSTALL_REASON: &str =
    "Updates are only available in AppImage builds on Linux.";
#[cfg(not(target_os = "linux"))]
const DISABLED_UNSUPPORTED_INSTALL_REASON: &str =
    "Updates are unavailable for this install. Download the latest release from GitHub.";

/// Plain app-level callback (quit, cancel quit).
pub type QuitTrigger = Arc<dyn Fn() + Send + Sync>;
/// Asks the app for quit consent; the callback receives `true` once every window agreed.
pub type ConsentRequester = Arc<dyn Fn(Box<dyn FnOnce(bool) + Send>) + Send + Sync>;
/// Builds the OS updater backend on `rune-update`'s worker thread (tests inject fakes).
pub type PlatformFactory = Arc<dyn Fn(PlatformDeps) -> Option<Arc<dyn Platform>> + Send + Sync>;

/// Everything a [`PlatformFactory`] needs to build a backend.
pub struct PlatformDeps {
    pub exe: PathBuf,
    pub config: RuneUpdaterConfig,
    pub feed: Arc<dyn Feed>,
    pub transport: Arc<dyn Transport>,
    pub store: Arc<dyn UpdateStore>,
    pub hooks: Arc<dyn UpdateHooks>,
}

/// Runtime configuration for [`DesktopUpdaterService`].
#[derive(Clone)]
pub struct UpdaterConfig {
    pub is_packaged: bool,
    pub current_version: String,
    pub feed_url: String,
    /// Base64 Ed25519 public key (32 bytes) that release manifests must be signed with.
    pub pubkey: Option<String>,
    pub startup_delay: Duration,
    pub poll_interval: Duration,
    /// Where `rune-update` keeps its store, staged bundles, and apply receipts.
    pub updates_dir: Option<PathBuf>,
    /// Running executable; defaults to `std::env::current_exe()`.
    pub current_exe: Option<PathBuf>,
    /// Asks every window for quit consent before the restart (unsaved-work guard).
    pub request_consent: Option<ConsentRequester>,
    /// Quits the app once the supervisor has taken over.
    pub request_quit: Option<QuitTrigger>,
    /// Releases a granted quit consent when the install fails before the handoff.
    pub cancel_quit: Option<QuitTrigger>,
    /// Overrides the network transport (tests).
    pub transport: Option<Arc<dyn Transport>>,
    /// Overrides the OS backend (tests).
    pub platform_factory: Option<PlatformFactory>,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self::from_build_env(false)
    }
}

impl UpdaterConfig {
    /// Builds the desktop configuration from build-time environment.
    pub fn from_build_env(is_packaged: bool) -> Self {
        let feed_url = option_env!("COWORK_UPDATER_FEED_URL")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_UPDATE_FEED_URL)
            .to_string();
        let pubkey = option_env!("COWORK_UPDATER_PUBKEY")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Self {
            is_packaged,
            current_version: resolve_desktop_app_version().to_string(),
            feed_url,
            pubkey,
            startup_delay: STARTUP_CHECK_DELAY,
            poll_interval: AUTOMATIC_CHECK_INTERVAL,
            updates_dir: None,
            current_exe: None,
            request_consent: None,
            request_quit: None,
            cancel_quit: None,
            transport: None,
            platform_factory: None,
        }
    }
}

/// Handles the process modes `rune-update` needs before any GUI or profile setup:
/// the `--apply-update` supervisor (never returns) and the `--version` banner the Linux
/// AppImage stager uses to verify a downloaded build. Returns `true` when the process should
/// exit without starting the app.
pub fn handle_process_entrypoints() -> bool {
    rune_update::apply::run_if_asked(|| {
        let env = cowork_config::env_map_from_process();
        Some(super::resolve_desktop_user_data_dir(
            super::is_packaged_build(),
            &env,
        ))
    });
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version")
    {
        println!("{}", version_banner(resolve_desktop_app_version()));
        return true;
    }
    false
}

/// `<slug> <version> (<channel>)`, the exact form the Linux stager matches.
fn version_banner(version: &str) -> String {
    format!("{APP_SLUG} {version} ({})", BuildChannel::Stable.as_str())
}

/// Decodes a base64 Ed25519 public key.
pub fn decode_public_key(raw: &str) -> Option<[u8; 32]> {
    BASE64_STANDARD
        .decode(raw.trim().as_bytes())
        .ok()?
        .try_into()
        .ok()
}

fn ensure_updatable_config(cfg: &UpdaterConfig) -> Result<[u8; 32], &'static str> {
    if !cfg.is_packaged {
        return Err(DISABLED_UNPACKAGED_REASON);
    }
    let Some(raw) = cfg.pubkey.as_deref() else {
        return Err(DISABLED_NO_PUBKEY_REASON);
    };
    decode_public_key(raw).ok_or(DISABLED_BAD_PUBKEY_REASON)
}

fn rune_config(cfg: &UpdaterConfig, public_key: [u8; 32]) -> RuneUpdaterConfig {
    let mut rc = RuneUpdaterConfig::new(APP_NAME, cfg.current_version.clone());
    rc.app_slug = APP_SLUG.to_string();
    rc.bundle_id = BUNDLE_ID.to_string();
    rc.build_channel = BuildChannel::Stable;
    rc.feed_channel = FEED_CHANNEL.to_string();
    rc.excluded_sibling_binaries = SIDECAR_BINARIES.iter().map(|s| s.to_string()).collect();
    // Warming launches the staged build with `--stage-warm`, which Cowork does not handle.
    rc.prewarm = false;
    rc.initial_delay = cfg.startup_delay;
    rc.check_interval = cfg.poll_interval.max(Duration::from_secs(1));
    rc.auto_check = true;
    rc.auto_install_on_ready = false;
    rc.install_on_quit = false;
    rc.updates_dir = cfg.updates_dir.clone();
    rc.user_agent = Some(format!("{APP_NAME}/{}", cfg.current_version));
    rc.trust = TrustPolicy {
        ed25519_public_keys: vec![public_key],
        signature_mode: SignatureMode::Required,
        enforce_monotonic_sequence: true,
        mac_team: MacTeamPolicy::Disabled,
        windows_publisher: WindowsPublisherPolicy::Disabled,
    };
    rc
}

/// Default per-OS backend.
fn build_os_platform(deps: PlatformDeps) -> Option<Arc<dyn Platform>> {
    #[cfg(target_os = "macos")]
    {
        use rune_update::engine::UpdateEngine;
        use rune_update::macos::{MacPlatform, MacUpdateConfig};
        let engine = Arc::new(UpdateEngine::new(
            deps.config.clone(),
            deps.feed,
            deps.transport,
            deps.store,
        ));
        MacPlatform::with_engine(
            &deps.exe,
            deps.config,
            MacUpdateConfig::default(),
            engine,
            deps.hooks,
        )
        .map(|p| Arc::new(p) as Arc<dyn Platform>)
    }
    #[cfg(windows)]
    {
        use rune_update::windows::{WindowsOptions, WindowsPlatform};
        WindowsPlatform::build(
            &deps.exe,
            deps.config,
            deps.feed,
            deps.transport,
            Some(deps.store),
            Some(deps.hooks),
            WindowsOptions::default(),
        )
        .map(|p| p as Arc<dyn Platform>)
    }
    #[cfg(target_os = "linux")]
    {
        use rune_update::linux::{Linux, LinuxUpdateConfig};
        let linux_cfg = LinuxUpdateConfig::from_updater(&deps.config)
            .with_appimage_inner_bin(Some(LINUX_INNER_BINARY.to_string()));
        Linux::new(
            &deps.exe,
            linux_cfg,
            deps.feed,
            deps.transport,
            deps.store,
            deps.hooks,
        )
        .map(|p| Arc::new(p) as Arc<dyn Platform>)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = deps;
        None
    }
}

/// What the feed last said, beyond what `rune-update` keeps.
#[derive(Default)]
struct FeedInfo {
    /// The feed is missing (HTTP 404) or has no entry for this platform.
    not_published: AtomicBool,
    /// `(version, notes)` of the last offered release.
    notes: Mutex<Option<(String, Option<String>)>>,
}

impl FeedInfo {
    fn notes_for(&self, version: &str) -> Option<String> {
        let guard = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(v, _)| v == version)
            .and_then(|(_, notes)| notes.clone())
    }
}

/// [`StaticJsonFeed`] plus release-notes capture and quiet handling of an unpublished feed.
struct CoworkFeed {
    inner: StaticJsonFeed,
    info: Arc<FeedInfo>,
}

fn is_missing_feed_error(err: &UpdateError) -> bool {
    err.to_string().contains("HTTP status 404")
}

fn sanitize_release_notes(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_RELEASE_NOTES_CHARS).collect())
}

impl Feed for CoworkFeed {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Result<FeedOutcome, UpdateError> {
        let outcome = match self.inner.check(ctx) {
            Err(err) if is_missing_feed_error(&err) => {
                self.info.not_published.store(true, Ordering::Release);
                return Ok(FeedOutcome::UpToDate);
            }
            Ok(FeedOutcome::NoTarget) => {
                self.info.not_published.store(true, Ordering::Release);
                return Ok(FeedOutcome::UpToDate);
            }
            other => other?,
        };
        self.info.not_published.store(false, Ordering::Release);
        if let FeedOutcome::Available(candidate) = &outcome {
            let notes = sanitize_release_notes(candidate.offer.notes.as_deref());
            *self.info.notes.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((candidate.offer.version.clone(), notes));
        }
        Ok(outcome)
    }

    fn external_artifact_url(&self, ctx: &CheckCtx<'_>, target_slug: &str) -> Option<String> {
        self.inner.external_artifact_url(ctx, target_slug)
    }
}

/// Routes `rune-update` diagnostics into the desktop log.
struct CoworkUpdateHooks {
    logger: Option<Arc<LocalLogger>>,
}

impl UpdateHooks for CoworkUpdateHooks {
    fn holds_profile(&self) -> ProfileLease {
        // `run()` exits before the updater starts unless this process claimed the profile.
        ProfileLease::Held
    }

    fn on_log(&self, is_error: bool, msg: &str) {
        let Some(logger) = &self.logger else {
            return;
        };
        let meta = json!({ "detail": strip_url_secrets(msg) });
        if is_error {
            logger.warn("updater", "rune-update reported an error", Some(&meta));
        } else {
            logger.info("updater", "rune-update", Some(&meta));
        }
    }
}

/// Inputs for turning a `rune-update` [`View`] into an [`UpdaterState`].
struct ViewContext<'a> {
    current_version: &'a str,
    packaged: bool,
    disabled_reason: Option<&'a str>,
    not_published: bool,
    notes: Option<String>,
    bytes_per_second: Option<u64>,
}

fn base_state(status: &str, ctx: &ViewContext<'_>) -> UpdaterState {
    UpdaterState {
        status: status.to_string(),
        version: None,
        notes: None,
        error: None,
        current_version: ctx.current_version.to_string(),
        available_version: None,
        download_progress: None,
        downloaded_bytes: None,
        total_bytes: None,
        bytes_per_second: None,
        packaged: ctx.packaged,
    }
}

fn disabled_state(reason: &str, ctx: &ViewContext<'_>) -> UpdaterState {
    UpdaterState {
        notes: Some(reason.to_string()),
        ..base_state("disabled", ctx)
    }
}

fn release_state(status: &str, version: &str, ctx: &ViewContext<'_>) -> UpdaterState {
    UpdaterState {
        version: Some(version.to_string()),
        available_version: Some(version.to_string()),
        notes: ctx.notes.clone(),
        ..base_state(status, ctx)
    }
}

fn map_view(view: &View, progress: Option<Progress>, ctx: ViewContext<'_>) -> UpdaterState {
    match view {
        View::Starting | View::Idle => base_state("idle", &ctx),
        View::Disabled => disabled_state(
            ctx.disabled_reason
                .unwrap_or(DISABLED_UNSUPPORTED_INSTALL_REASON),
            &ctx,
        ),
        View::Checking => base_state("checking", &ctx),
        View::UpToDate if ctx.not_published => disabled_state(DISABLED_MISSING_FEED_REASON, &ctx),
        View::UpToDate => UpdaterState {
            version: Some(ctx.current_version.to_string()),
            ..base_state("up-to-date", &ctx)
        },
        View::Downloading(version) => {
            let mut state = release_state("downloading", version, &ctx);
            if let Some(p) = progress {
                state.download_progress = p.fraction().map(|f| (f * 100.0) as f32);
                state.downloaded_bytes = Some(p.downloaded);
                state.total_bytes = (p.total > 0).then_some(p.total);
                state.bytes_per_second = ctx.bytes_per_second;
            }
            state
        }
        View::Ready(version) | View::Installed(version) => UpdaterState {
            download_progress: Some(100.0),
            ..release_state("downloaded", version, &ctx)
        },
        View::DownloadRequired(version) => release_state("available", version, &ctx),
        View::Installing(version) => release_state("installing", version, &ctx),
        View::Error(message) => UpdaterState {
            error: Some(strip_url_secrets(message)),
            ..base_state("error", &ctx)
        },
    }
}

/// Mutable bookkeeping guarded together with the published state.
struct Tracker {
    state: UpdaterState,
    last_view: Option<View>,
    notified_version: Option<String>,
    speed_sample: Option<(Instant, u64)>,
    bytes_per_second: Option<u64>,
}

struct Shared {
    service: Mutex<Option<UpdaterService>>,
    tracker: Mutex<Tracker>,
    feed_info: Arc<FeedInfo>,
    disabled_reason: Arc<Mutex<Option<&'static str>>>,
    tickets: Mutex<Vec<Ticket>>,
    started: AtomicBool,
    disposed: AtomicBool,
    /// The app granted quit consent for an install that has not handed off yet.
    consent_granted: AtomicBool,
    pump_stop: AtomicBool,
    pump_tx: Mutex<Option<mpsc::Sender<()>>>,
}

/// Cross-platform desktop auto-updater integrated with the native worker.
#[derive(Clone)]
pub struct DesktopUpdaterService {
    config: Arc<UpdaterConfig>,
    logger: Option<Arc<LocalLogger>>,
    emit: Arc<dyn Fn(StoreEvent) + Send + Sync>,
    notifications: Option<DesktopNotificationService>,
    analytics: Option<ProductAnalyticsService>,
    shared: Arc<Shared>,
}

impl DesktopUpdaterService {
    /// Creates an updater using default build-time configuration for unpackaged dev runs.
    pub fn new(
        logger: Option<Arc<LocalLogger>>,
        emit: Arc<dyn Fn(StoreEvent) + Send + Sync>,
    ) -> Self {
        Self::with_config(UpdaterConfig::from_build_env(false), logger, emit)
    }

    /// Creates an updater with explicit runtime or test settings.
    pub fn with_config(
        config: UpdaterConfig,
        logger: Option<Arc<LocalLogger>>,
        emit: Arc<dyn Fn(StoreEvent) + Send + Sync>,
    ) -> Self {
        let initial = compute_initial_state(&config);
        Self {
            config: Arc::new(config),
            logger,
            emit,
            notifications: None,
            analytics: None,
            shared: Arc::new(Shared {
                service: Mutex::new(None),
                tracker: Mutex::new(Tracker {
                    state: initial,
                    last_view: None,
                    notified_version: None,
                    speed_sample: None,
                    bytes_per_second: None,
                }),
                feed_info: Arc::new(FeedInfo::default()),
                disabled_reason: Arc::new(Mutex::new(None)),
                tickets: Mutex::new(Vec::new()),
                started: AtomicBool::new(false),
                disposed: AtomicBool::new(false),
                consent_granted: AtomicBool::new(false),
                pump_stop: AtomicBool::new(false),
                pump_tx: Mutex::new(None),
            }),
        }
    }

    /// Attaches OS desktop notifications for update-ready prompts.
    pub fn with_notifications(mut self, notifications: DesktopNotificationService) -> Self {
        self.notifications = Some(notifications);
        self
    }

    /// Attaches privacy-respecting product analytics for update funnel telemetry.
    pub fn with_analytics(mut self, analytics: ProductAnalyticsService) -> Self {
        self.analytics = Some(analytics);
        self
    }

    /// Returns the latest updater snapshot.
    pub fn get_state(&self) -> UpdaterState {
        self.shared
            .tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }

    /// Starts `rune-update` (first check after the startup delay, then periodic checks).
    pub fn start(&self) {
        if self.shared.disposed.load(Ordering::Acquire)
            || self.shared.started.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let public_key = match ensure_updatable_config(&self.config) {
            Ok(key) => key,
            Err(reason) => {
                self.publish(disabled_state(reason, &self.view_context(None)));
                return;
            }
        };

        let mut rc = rune_config(&self.config, public_key);
        let updates_dir = rc.updates_dir.clone().unwrap_or_else(|| {
            let env = cowork_config::env_map_from_process();
            super::resolve_desktop_user_data_dir(self.config.is_packaged, &env).join("updates")
        });
        rc.updates_dir = Some(updates_dir.clone());
        let store: Arc<dyn UpdateStore> =
            Arc::new(FileUpdateStore::new(updates_dir.join("updater-store.json")));
        let hooks: Arc<dyn UpdateHooks> = Arc::new(CoworkUpdateHooks {
            logger: self.logger.clone(),
        });
        let transport: Arc<dyn Transport> = self
            .config
            .transport
            .clone()
            .unwrap_or_else(|| Arc::new(UreqTransport::new()));
        let feed: Arc<dyn Feed> = Arc::new(CoworkFeed {
            inner: StaticJsonFeed::new(self.config.feed_url.clone()).with_expected_identity(
                FEED_APP,
                FEED_ARTIFACT,
                FEED_CHANNEL,
            ),
            info: self.shared.feed_info.clone(),
        });

        let exe = self
            .config
            .current_exe
            .clone()
            .or_else(|| std::env::current_exe().ok());
        let factory = self.config.platform_factory.clone();
        let disabled_reason = self.shared.disabled_reason.clone();
        let deps_cfg = rc.clone();
        let deps_store = store.clone();
        let deps_hooks = hooks.clone();
        let make = Box::new(move || {
            let platform = exe.and_then(|exe| {
                let deps = PlatformDeps {
                    exe,
                    config: deps_cfg,
                    feed,
                    transport,
                    store: deps_store,
                    hooks: deps_hooks,
                };
                match factory {
                    Some(factory) => factory(deps),
                    None => build_os_platform(deps),
                }
            });
            if platform.is_none() {
                *disabled_reason.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(DISABLED_UNSUPPORTED_INSTALL_REASON);
            }
            platform
        });

        let (pump_tx, pump_rx) = mpsc::channel::<()>();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let waker_tx = Mutex::new(pump_tx.clone());
        let waker_pending = wake_pending.clone();
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !waker_pending.swap(true, Ordering::AcqRel) {
                let _ = waker_tx.lock().unwrap_or_else(|e| e.into_inner()).send(());
            }
        });

        let service = UpdaterService::start(
            &rc,
            make,
            Some(store),
            Some(hooks),
            Some(self.quit_requester()),
            Some(waker),
        );
        *self
            .shared
            .service
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(service);
        *self
            .shared
            .pump_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(pump_tx);

        let svc = self.clone();
        let spawned = std::thread::Builder::new()
            .name("cowork-updater".to_string())
            .spawn(move || {
                while pump_rx.recv().is_ok() {
                    wake_pending.store(false, Ordering::Release);
                    if svc.shared.pump_stop.load(Ordering::Acquire) {
                        break;
                    }
                    svc.pump();
                }
            });
        if let Err(err) = spawned {
            self.log_warn(
                "failed to start updater thread",
                json!({ "error": err.to_string() }),
            );
        }
        self.pump();
    }

    /// Stops background checks and releases `rune-update` during shutdown.
    pub fn dispose(&self) {
        if self.shared.disposed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.pump_stop.store(true, Ordering::Release);
        if let Some(tx) = self
            .shared
            .pump_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
        let service = self
            .shared
            .service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut service) = service {
            service.quitting();
            service.finish_quit();
        }
    }

    /// Runs an update check (from the UI or menu).
    pub fn check_for_updates(&self) {
        if !self.with_service(|svc| Some(svc.check())) {
            self.refresh_disabled_state();
        }
    }

    /// Opens the manual download for releases that need one, otherwise checks again.
    /// Downloads normally start on their own once a check finds a release.
    pub fn download_update(&self) {
        let ran = self.with_service(|svc| match svc.snapshot().state {
            View::DownloadRequired(_) => Some(svc.install()),
            _ => Some(svc.check()),
        });
        if !ran {
            self.refresh_disabled_state();
        }
    }

    /// Restarts into the downloaded update after the app agrees to quit.
    pub fn quit_and_install(&self) {
        let mut can_install = false;
        self.with_service(|svc| {
            can_install = matches!(svc.snapshot().state, View::Ready(_) | View::Installed(_));
            can_install.then(|| svc.install())
        });
        if !can_install {
            return;
        }
        if let Some(analytics) = &self.analytics {
            let mut props = BTreeMap::new();
            props.insert("status".to_string(), json!("started"));
            let _ = analytics.capture_event("update_install_started", &props);
        }
        if let Some(logger) = &self.logger {
            logger.info("updater", "restarting to install downloaded update", None);
        }
    }

    /// Opens the latest GitHub releases notes page in the user's browser.
    pub fn open_release_notes(&self) -> anyhow::Result<()> {
        open_external_url_os(RELEASE_NOTES_URL)
    }

    /// Runs `f` against the live service, then publishes the result. Returns `false` when the
    /// service is not running (disabled or disposed).
    fn with_service(&self, f: impl FnOnce(&mut UpdaterService) -> Option<Ticket>) -> bool {
        {
            let mut guard = self
                .shared
                .service
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(svc) = guard.as_mut() else {
                return false;
            };
            if let Some(ticket) = f(svc) {
                self.shared
                    .tickets
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ticket);
            }
        }
        self.pump();
        true
    }

    fn refresh_disabled_state(&self) {
        if let Err(reason) = ensure_updatable_config(&self.config) {
            self.publish(disabled_state(reason, &self.view_context(None)));
        }
    }

    fn quit_requester(&self) -> QuitRequester {
        let consent = self.config.request_consent.clone();
        let shared = self.shared.clone();
        Arc::new(
            move |_attempt, reply: Box<dyn FnOnce(QuitDecision) + Send>| {
                let shared = shared.clone();
                let decide = move |approved: bool| {
                    shared.consent_granted.store(approved, Ordering::Release);
                    reply(if approved {
                        QuitDecision::Approved
                    } else {
                        QuitDecision::Cancelled
                    });
                };
                match &consent {
                    Some(ask) => ask(Box::new(decide)),
                    None => decide(true),
                }
            },
        )
    }

    /// Drains `rune-update`, publishes state changes, and quits after a handoff. Holds the
    /// service lock throughout so concurrent pumps publish snapshots in order.
    fn pump(&self) {
        let mut guard = self
            .shared
            .service
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(svc) = guard.as_mut() else {
            return;
        };
        svc.poll();
        self.shared
            .tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|t| svc.take_answer(*t).is_none());
        if let Some(err) = svc.take_apply_error() {
            self.log_warn(
                "previous update failed to apply",
                json!({ "error": strip_url_secrets(&err) }),
            );
        }
        let handoff = svc.take_handoff_quit();
        let snapshot = svc.snapshot().clone();
        let previous = self.observe(&snapshot.state, snapshot.progress);

        if handoff {
            self.shared.consent_granted.store(false, Ordering::Release);
            if let Some(logger) = &self.logger {
                logger.info("updater", "update handed off; quitting to relaunch", None);
            }
            if let Some(quit) = &self.config.request_quit {
                quit();
            }
            return;
        }

        // A granted quit consent must be released if the install fails before the handoff, or
        // the app stays in Rune's "handoff approved" state.
        let was_installing = matches!(previous, Some(View::Installing(_)));
        let installing = matches!(snapshot.state, View::Installing(_));
        let failed = matches!(snapshot.state, View::Error(_)) || (was_installing && !installing);
        if failed
            && self.shared.consent_granted.swap(false, Ordering::AcqRel)
            && let Some(cancel) = &self.config.cancel_quit
        {
            cancel();
        }
    }

    /// Records `view`, fires analytics and notifications for transitions, and emits the new
    /// state when it changed. Returns the previous view.
    fn observe(&self, view: &View, progress: Option<Progress>) -> Option<View> {
        let mut tracker = self
            .shared
            .tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = tracker.last_view.replace(view.clone());
        let not_published = self.shared.feed_info.not_published.load(Ordering::Acquire);

        if previous.as_ref() != Some(view) {
            self.track_transition(previous.as_ref(), view, not_published);
        }

        match (view, progress) {
            (View::Downloading(_), Some(p)) => {
                let now = Instant::now();
                match tracker.speed_sample {
                    Some((at, bytes)) if p.downloaded >= bytes => {
                        let elapsed = now.duration_since(at);
                        if elapsed >= SPEED_SAMPLE_MIN_INTERVAL {
                            let rate =
                                ((p.downloaded - bytes) as f64 / elapsed.as_secs_f64()) as u64;
                            tracker.bytes_per_second = Some(match tracker.bytes_per_second {
                                Some(prev) => (prev + rate) / 2,
                                None => rate,
                            });
                            tracker.speed_sample = Some((now, p.downloaded));
                        }
                    }
                    _ => tracker.speed_sample = Some((now, p.downloaded)),
                }
            }
            (View::Downloading(_), None) => {}
            _ => {
                tracker.speed_sample = None;
                tracker.bytes_per_second = None;
            }
        }

        let notes = match view {
            View::Downloading(v)
            | View::Ready(v)
            | View::Installed(v)
            | View::DownloadRequired(v)
            | View::Installing(v) => self.shared.feed_info.notes_for(v),
            _ => None,
        };
        let disabled_reason = *self
            .shared
            .disabled_reason
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let next = map_view(
            view,
            progress,
            ViewContext {
                current_version: &self.config.current_version,
                packaged: self.config.is_packaged,
                disabled_reason,
                not_published,
                notes,
                bytes_per_second: tracker.bytes_per_second,
            },
        );

        let ready_version = match view {
            View::Ready(v) | View::Installed(v)
                if tracker.notified_version.as_deref() != Some(v.as_str()) =>
            {
                tracker.notified_version = Some(v.clone());
                Some(v.clone())
            }
            _ => None,
        };
        if tracker.state != next {
            tracker.state = next.clone();
            (self.emit)(StoreEvent::UpdaterChanged(next));
        }
        drop(tracker);

        if let Some(version) = ready_version {
            self.notify_update_ready(&version);
        }
        previous
    }

    fn track_transition(&self, previous: Option<&View>, view: &View, not_published: bool) {
        match (previous, view) {
            (Some(View::Checking), View::UpToDate) => {
                let status = if not_published {
                    "not-published"
                } else {
                    "up-to-date"
                };
                self.track_checked(false, status);
            }
            (
                Some(View::Checking),
                View::Downloading(_) | View::Ready(_) | View::DownloadRequired(_),
            ) => self.track_checked(true, "available"),
            (Some(View::Checking), View::Error(message)) => {
                self.track_checked(false, "error");
                self.log_warn(
                    "update check failed",
                    json!({ "error": strip_url_secrets(message) }),
                );
            }
            (Some(View::Downloading(_)), View::Ready(_)) => self.track_downloaded("success", None),
            (Some(View::Downloading(_)), View::Error(message)) => {
                self.track_downloaded("error", Some("stage"));
                self.log_warn(
                    "update download failed",
                    json!({ "error": strip_url_secrets(message) }),
                );
            }
            (Some(View::Installing(_)), View::Error(message)) => self.log_warn(
                "update install failed",
                json!({ "error": strip_url_secrets(message) }),
            ),
            _ => {}
        }
    }

    fn view_context(&self, disabled_reason: Option<&'static str>) -> ViewContext<'_> {
        ViewContext {
            current_version: &self.config.current_version,
            packaged: self.config.is_packaged,
            disabled_reason,
            not_published: false,
            notes: None,
            bytes_per_second: None,
        }
    }

    fn publish(&self, next: UpdaterState) {
        let mut tracker = self
            .shared
            .tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if tracker.state != next {
            tracker.state = next.clone();
            (self.emit)(StoreEvent::UpdaterChanged(next));
        }
    }

    fn notify_update_ready(&self, version: &str) {
        if let Some(notifications) = &self.notifications {
            notifications.show(
                &format!("cowork-update-ready-{version}"),
                &format!("Cowork {version} Ready to Install"),
                "Restart Cowork from Updates settings or the banner to apply this update.",
            );
        }
    }

    fn track_checked(&self, update_available: bool, status: &str) {
        if let Some(analytics) = &self.analytics {
            let mut props = BTreeMap::new();
            props.insert("updateAvailable".to_string(), json!(update_available));
            props.insert("status".to_string(), json!(status));
            let _ = analytics.capture_event("update_checked", &props);
        }
    }

    fn track_downloaded(&self, status: &str, error_category: Option<&str>) {
        if let Some(analytics) = &self.analytics {
            let mut props = BTreeMap::new();
            props.insert("status".to_string(), json!(status));
            if let Some(cat) = error_category {
                props.insert("errorCategory".to_string(), json!(cat));
            }
            let _ = analytics.capture_event("update_downloaded", &props);
        }
    }

    fn log_warn(&self, message: &str, meta: serde_json::Value) {
        if let Some(logger) = &self.logger {
            logger.warn("updater", message, Some(&meta));
        }
    }
}

fn compute_initial_state(cfg: &UpdaterConfig) -> UpdaterState {
    let ctx = ViewContext {
        current_version: &cfg.current_version,
        packaged: cfg.is_packaged,
        disabled_reason: None,
        not_published: false,
        notes: None,
        bytes_per_second: None,
    };
    match ensure_updatable_config(cfg) {
        Ok(_) => base_state("idle", &ctx),
        Err(reason) => disabled_state(reason, &ctx),
    }
}

#[cfg(test)]
mod tests;
