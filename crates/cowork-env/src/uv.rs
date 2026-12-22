use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use cowork_config::canonicalize_sync;
use cowork_sandbox::scratch_roots;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use uuid::Uuid;

use crate::error::{EnvError, Result};

/// Canonical environment pointers describing a `uv` cache and optional active `.venv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UvEnvironmentPaths {
    pub cache_dir: PathBuf,
    pub venv_dir: Option<PathBuf>,
    pub venv_bin_dir: Option<PathBuf>,
    pub python_executable: PathBuf,
    pub offline: bool,
    pub wheelhouse_dir: Option<PathBuf>,
}

/// Configuration for `UvPythonManager`.
#[derive(Debug, Clone)]
pub struct UvManagerConfig {
    /// Cowork home root (`~/.cowork`, honoring `COWORK_HOME_OVERRIDE`).
    pub cowork_home: PathBuf,
    /// Explicit `uv` binary path (typically `<runtime>/dependencies/bin/uv`).
    pub uv_binary: Option<PathBuf>,
    /// Sealed base runtime Python executable (`<runtime>/dependencies/python/bin/python3`).
    pub base_python: PathBuf,
    /// Optional offline `.whl` wheelhouse directory (`<runtime>/wheels`).
    pub wheelhouse_dir: Option<PathBuf>,
    /// Enforce offline package resolution (`--offline --no-index`).
    pub offline: bool,
    /// Command timeout for `uv venv` and `uv pip install`.
    pub timeout: Duration,
}

/// RAII handle to an isolated, disposable `.venv` backed by `<cowork_home>/cache/uv`.
#[derive(Debug)]
pub struct EphemeralPythonEnv {
    venv_dir: PathBuf,
    python_executable: PathBuf,
    env_paths: UvEnvironmentPaths,
    cleaned: bool,
}

impl EphemeralPythonEnv {
    pub fn venv_dir(&self) -> &Path {
        &self.venv_dir
    }

    pub fn python_executable(&self) -> &Path {
        &self.python_executable
    }

    pub fn env_paths(&self) -> &UvEnvironmentPaths {
        &self.env_paths
    }

    pub fn cleanup(mut self) -> Result<()> {
        self.cleaned = true;
        if self.venv_dir.exists() {
            std::fs::remove_dir_all(&self.venv_dir)?;
        }
        Ok(())
    }
}

impl Drop for EphemeralPythonEnv {
    fn drop(&mut self) {
        if !self.cleaned && self.venv_dir.exists() {
            let _ = std::fs::remove_dir_all(&self.venv_dir);
        }
    }
}

/// Kills a spawned `uv` process group on drop unless disarmed after `child.wait()` reaps it.
/// Declare immediately after `child` so Rust drops this guard (while the leader PID is still
/// unreaped) before dropping `child`.
#[cfg(unix)]
struct ProcessGroupGuard(Option<i32>);

#[cfg(unix)]
impl ProcessGroupGuard {
    fn new(raw_pid: Option<u32>) -> Self {
        let pgid = raw_pid.and_then(|p| i32::try_from(p).ok());
        Self(pgid.filter(|&p| p > 0))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.0.take() {
            // SAFETY: `pgid` is positive and leads the process group created via
            // `process_group(0)`, and `child` stays owned and unreaped until this guard drops.
            unsafe {
                let _ = libc::killpg(pgid, libc::SIGKILL);
            }
        }
    }
}

async fn read_pipe<R: AsyncRead + Unpin>(pipe: Option<R>) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    if let Some(mut reader) = pipe {
        reader.read_to_end(&mut buf).await?;
    }
    Ok(buf)
}

/// Manages `<cowork_home>/cache/uv` and provisions cached or ephemeral virtual environments
/// without mutating sealed base runtime directories.
#[derive(Debug, Clone)]
pub struct UvPythonManager {
    cfg: UvManagerConfig,
}

impl UvPythonManager {
    pub fn new(cfg: UvManagerConfig) -> Self {
        Self { cfg }
    }

    /// Returns `<cowork_home>/cache/uv`.
    pub fn cache_dir(&self) -> PathBuf {
        self.cfg.cowork_home.join("cache").join("uv")
    }

    /// Returns `<cowork_home>/cache/uv/venvs` for content-addressed reusable environments.
    pub fn cached_venvs_dir(&self) -> PathBuf {
        self.cache_dir().join("venvs")
    }

    fn resolve_uv_binary(&self) -> Result<PathBuf> {
        if let Some(explicit) = &self.cfg.uv_binary
            && explicit.is_file()
        {
            return Ok(explicit.clone());
        }
        if let Some(parent) = self.cfg.base_python.parent() {
            let sibling_name = if cfg!(windows) { "uv.exe" } else { "uv" };
            let candidate = parent.join(sibling_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(EnvError::UvUnavailable(format!(
            "No managed uv binary configured (base_python={})",
            self.cfg.base_python.display()
        )))
    }

    fn default_link_mode() -> &'static str {
        if cfg!(target_os = "macos") {
            "clone"
        } else if cfg!(target_os = "windows") {
            "hardlink"
        } else {
            "copy"
        }
    }

    fn venv_bin_and_python(venv_dir: &Path) -> (PathBuf, PathBuf) {
        if cfg!(windows) {
            let bin = venv_dir.join("Scripts");
            let py = bin.join("python.exe");
            (bin, py)
        } else {
            let bin = venv_dir.join("bin");
            let py3 = bin.join("python3");
            let py = if py3.exists() {
                py3
            } else {
                bin.join("python")
            };
            (bin, py)
        }
    }

    async fn run_uv(&self, args: &[String]) -> Result<()> {
        let uv_bin = self.resolve_uv_binary()?;
        let cache_dir = self.cache_dir();
        std::fs::create_dir_all(&cache_dir)?;

        let mut env: HashMap<String, String> = HashMap::new();
        if cowork_sandbox::host_platform() == "win32" {
            for sys_key in [
                "SystemRoot",
                "WINDIR",
                "TEMP",
                "TMP",
                "PATHEXT",
                "ComSpec",
                "PATH",
            ] {
                if let Ok(val) = std::env::var(sys_key) {
                    env.insert(sys_key.to_owned(), val);
                }
            }
        } else {
            env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
        }
        env.insert(
            "UV_CACHE_DIR".to_owned(),
            cache_dir.to_string_lossy().into_owned(),
        );
        env.insert("UV_PYTHON_PREFERENCE".to_owned(), "only-system".to_owned());
        env.insert("UV_NO_MANAGED_PYTHON".to_owned(), "1".to_owned());
        env.insert("UV_PYTHON_DOWNLOADS".to_owned(), "never".to_owned());
        env.insert(
            "UV_LINK_MODE".to_owned(),
            Self::default_link_mode().to_owned(),
        );
        if self.cfg.offline {
            env.insert("UV_OFFLINE".to_owned(), "1".to_owned());
            env.insert("UV_NO_INDEX".to_owned(), "1".to_owned());
        }
        if let Some(wh) = &self.cfg.wheelhouse_dir {
            env.insert(
                "UV_FIND_LINKS".to_owned(),
                wh.to_string_lossy().into_owned(),
            );
        }

        let mut cmd = Command::new(&uv_bin);
        cmd.args(args)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            EnvError::UvFailed(format!("Failed spawning {}: {e}", uv_bin.display()))
        })?;
        #[cfg(unix)]
        let mut group_guard = ProcessGroupGuard::new(child.id());
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let wait_and_read = async {
            let (_, stderr) = tokio::try_join!(read_pipe(stdout_pipe), read_pipe(stderr_pipe))?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, stderr))
        };

        match tokio::time::timeout(self.cfg.timeout, wait_and_read).await {
            Ok(Ok((status, stderr))) => {
                #[cfg(unix)]
                group_guard.disarm();
                if status.success() {
                    Ok(())
                } else {
                    Err(EnvError::UvFailed(format!(
                        "uv {:?} exited with {:?}: {}",
                        args,
                        status.code(),
                        String::from_utf8_lossy(&stderr).trim()
                    )))
                }
            }
            Ok(Err(e)) => Err(EnvError::UvFailed(format!("uv wait failed: {e}"))),
            Err(_) => {
                // Kill the whole process group while `child` is still owned and unreaped,
                // then give the child a brief moment to be reaped before returning.
                #[cfg(unix)]
                drop(group_guard);
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
                Err(EnvError::UvFailed(format!(
                    "uv {:?} timed out after {}ms",
                    args,
                    self.cfg.timeout.as_millis()
                )))
            }
        }
    }

    /// Creates an isolated ephemeral `.venv` in canonical scratch space and optionally installs `packages`.
    pub async fn provision_ephemeral_venv(&self, packages: &[&str]) -> Result<EphemeralPythonEnv> {
        let scratch_base = scratch_roots(None)
            .into_iter()
            .next()
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&scratch_base)?;
        let canonical_scratch = canonicalize_sync(&scratch_base);
        let venv_dir =
            canonical_scratch.join(format!("cowork-uv-venv-{}", Uuid::new_v4().simple()));

        let cache_dir = self.cache_dir();
        std::fs::create_dir_all(&cache_dir)?;

        let venv_args = vec![
            "venv".to_owned(),
            "--no-project".to_owned(),
            "--python".to_owned(),
            self.cfg.base_python.to_string_lossy().into_owned(),
            "--cache-dir".to_owned(),
            cache_dir.to_string_lossy().into_owned(),
            "--link-mode".to_owned(),
            Self::default_link_mode().to_owned(),
            venv_dir.to_string_lossy().into_owned(),
        ];

        if let Err(err) = self.run_uv(&venv_args).await {
            let _ = std::fs::remove_dir_all(&venv_dir);
            return Err(err);
        }

        let (venv_bin, venv_py) = Self::venv_bin_and_python(&venv_dir);

        if !packages.is_empty() {
            let mut pip_args = vec![
                "pip".to_owned(),
                "install".to_owned(),
                "--python".to_owned(),
                venv_py.to_string_lossy().into_owned(),
                "--cache-dir".to_owned(),
                cache_dir.to_string_lossy().into_owned(),
                "--link-mode".to_owned(),
                Self::default_link_mode().to_owned(),
            ];
            if self.cfg.offline {
                pip_args.push("--offline".to_owned());
                pip_args.push("--no-index".to_owned());
            }
            if let Some(wh) = &self.cfg.wheelhouse_dir {
                pip_args.push("--find-links".to_owned());
                pip_args.push(wh.to_string_lossy().into_owned());
            }
            for pkg in packages {
                pip_args.push((*pkg).to_owned());
            }
            if let Err(err) = self.run_uv(&pip_args).await {
                let _ = std::fs::remove_dir_all(&venv_dir);
                return Err(err);
            }
        }

        let (_, resolved_py) = Self::venv_bin_and_python(&venv_dir);
        let env_paths = UvEnvironmentPaths {
            cache_dir,
            venv_dir: Some(venv_dir.clone()),
            venv_bin_dir: Some(venv_bin),
            python_executable: resolved_py.clone(),
            offline: self.cfg.offline,
            wheelhouse_dir: self.cfg.wheelhouse_dir.clone(),
        };

        Ok(EphemeralPythonEnv {
            venv_dir,
            python_executable: resolved_py,
            env_paths,
            cleaned: false,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn process_group_guard_ignores_non_positive_and_overflowing_pids() {
        assert_eq!(ProcessGroupGuard::new(None).0, None);
        assert_eq!(ProcessGroupGuard::new(Some(0)).0, None);
        assert_eq!(ProcessGroupGuard::new(Some(u32::MAX)).0, None);
        assert_eq!(ProcessGroupGuard::new(Some(i32::MAX as u32 + 1)).0, None);
        let mut guard = ProcessGroupGuard::new(Some(42));
        assert_eq!(guard.0, Some(42));
        guard.disarm();
        assert_eq!(guard.0, None);
    }

    #[tokio::test]
    async fn cancelled_run_uv_kills_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let uv_bin = tmp.path().join("uv");
        let pid_file = tmp.path().join("child.pid");
        std::fs::write(&uv_bin, "#!/bin/sh\nsleep 30 &\necho $! > \"$1\"\nwait\n").unwrap();
        std::fs::set_permissions(&uv_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mgr = UvPythonManager::new(UvManagerConfig {
            cowork_home: tmp.path().join("cowork"),
            uv_binary: Some(uv_bin),
            base_python: tmp.path().join("python3"),
            wheelhouse_dir: None,
            offline: true,
            timeout: Duration::from_secs(30),
        });
        let args = vec![pid_file.to_string_lossy().into_owned()];

        let pid: i32 = tokio::select! {
            res = mgr.run_uv(&args) => {
                panic!("expected run_uv to stay pending until cancelled, got {res:?}");
            }
            pid = async {
                for _ in 0..200 {
                    if let Ok(raw) = std::fs::read_to_string(&pid_file)
                        && raw.ends_with('\n')
                        && let Some(line) = raw.lines().next()
                        && let Ok(pid) = line.trim().parse::<i32>()
                    {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                panic!("timed out waiting for fake uv pid file");
            } => pid,
        };

        let mut gone = false;
        for _ in 0..200 {
            // SAFETY: signal 0 only probes whether `pid` exists.
            if unsafe { libc::kill(pid, 0) } != 0 {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            gone,
            "grandchild {pid} must be killed when run_uv is dropped"
        );
    }

    #[tokio::test]
    async fn run_uv_timeout_returns_error() {
        let tmp = tempfile::tempdir().unwrap();
        let uv_bin = tmp.path().join("uv");
        std::fs::write(&uv_bin, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&uv_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mgr = UvPythonManager::new(UvManagerConfig {
            cowork_home: tmp.path().join("cowork"),
            uv_binary: Some(uv_bin),
            base_python: tmp.path().join("python3"),
            wheelhouse_dir: None,
            offline: true,
            timeout: Duration::from_millis(100),
        });

        let err = mgr.run_uv(&[]).await.unwrap_err().to_string();
        assert!(err.contains("timed out"), "{err}");
    }
}
