use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use uuid::Uuid;

use crate::context::{ToolError, ToolResult};
use crate::memory::slugify;

/// Per-invocation git timeout (TS `DEFAULT_TIMEOUT_MS`). A hanging hook or LFS smudge filter
/// must not block thread creation forever.
pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_millis(30_000);

#[cfg(unix)]
const PRIVATE_DIR_MODE: u32 = 0o700;

fn is_allowed_git_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "USERPROFILE"
            | "HOMEDRIVE"
            | "HOMEPATH"
            | "LANG"
            | "TMPDIR"
            | "TEMP"
            | "TMP"
            | "SYSTEMROOT"
            | "WINDIR"
            | "PATHEXT"
            | "COMSPEC"
            | "LOCALAPPDATA"
            | "APPDATA"
            | "GIT_CONFIG_NOSYSTEM"
            | "GIT_CONFIG_GLOBAL"
            | "GIT_TERMINAL_PROMPT"
            | "SSH_AUTH_SOCK"
            | "GNUPGHOME"
    ) || upper.starts_with("LC_")
        || upper.starts_with("GIT_AUTHOR_")
        || upper.starts_with("GIT_COMMITTER_")
}

fn build_git_env(source: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut has_path = false;
    let mut has_terminal_prompt = false;
    #[cfg(windows)]
    let mut has_system_root = false;
    for (k, v) in source {
        if !is_allowed_git_env_key(k) {
            continue;
        }
        if k.eq_ignore_ascii_case("PATH") {
            has_path = true;
        } else if k.eq_ignore_ascii_case("GIT_TERMINAL_PROMPT") {
            has_terminal_prompt = true;
        }
        #[cfg(windows)]
        if k.eq_ignore_ascii_case("SYSTEMROOT") {
            has_system_root = true;
        }
        out.push((k.clone(), v.clone()));
    }
    // Preserve minimal host lookup variables when callers pass an empty env map (e.g. tests).
    if !has_path && let Ok(path) = std::env::var("PATH") {
        out.push(("PATH".to_owned(), path));
    }
    #[cfg(windows)]
    if !has_system_root && let Ok(root) = std::env::var("SystemRoot") {
        out.push(("SystemRoot".to_owned(), root));
    }
    if !has_terminal_prompt {
        out.push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
    }
    out
}

#[derive(Debug, Clone)]
pub struct WorktreeCreateOptions {
    pub source_cwd: PathBuf,
    pub base_ref: Option<String>,
    pub branch_name: Option<String>,
    pub title_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorktree {
    pub path: PathBuf,
    pub repo_root: PathBuf,
    pub branch_name: String,
    pub base_ref: String,
    pub base_commit: String,
}

#[derive(Debug, Clone)]
pub struct WorktreeService {
    cowork_home: PathBuf,
    env: HashMap<String, String>,
    git_timeout: Duration,
}

/// Rejects refs that git would parse as options (`--force`, `--lock`, ...) or that carry
/// control characters. Returns the trimmed ref (TS `assertSafeRef`).
pub fn assert_safe_ref(raw: &str) -> ToolResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ToolError::InvalidArguments(
            "Worktree ref must be non-empty".to_owned(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(ToolError::InvalidArguments(
            "Worktree ref must not start with '-'".to_owned(),
        ));
    }
    if trimmed.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err(ToolError::InvalidArguments(
            "Worktree ref contains control characters".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Lexical containment (TS `isPathInside`): `target` equal to or below `root`.
fn is_path_inside(root: &Path, target: &Path) -> bool {
    target.starts_with(root)
        && !target.strip_prefix(root).is_ok_and(|rel| {
            rel.components()
                .any(|c| c == std::path::Component::ParentDir)
        })
}

fn assert_managed_path(root: &Path, target: &Path) -> ToolResult<()> {
    if !is_path_inside(root, target) {
        return Err(ToolError::PathDenied(
            "Managed worktree path escaped ~/.cowork/worktrees".to_owned(),
        ));
    }
    Ok(())
}

/// TS `formatGitFailure`: prefer stderr, fall back to stdout, omit the detail when both are empty.
fn format_git_failure(args: &[&str], stderr: &str, stdout: &str) -> String {
    let detail = if stderr.is_empty() { stdout } else { stderr }.trim();
    if detail.is_empty() {
        format!("git {} failed", args.join(" "))
    } else {
        format!("git {} failed: {detail}", args.join(" "))
    }
}

fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(PRIVATE_DIR_MODE);
    }
    builder.create(dir)
}

#[cfg(unix)]
fn harden_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // Best-effort hardening only.
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(PRIVATE_DIR_MODE));
}

#[cfg(not(unix))]
fn harden_dir(_dir: &Path) {}

/// Kills the whole process group led by `pid` (git plus any hook / filter grandchildren).
#[cfg(unix)]
fn kill_process_group(pid: Option<u32>) {
    if let Some(pid) = pid.and_then(|p| libc::pid_t::try_from(p).ok())
        && pid > 0
    {
        // SAFETY: plain syscall; `pid` leads the group created via `process_group(0)`.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: Option<u32>) {}

/// Kills a spawned git process group on drop unless disarmed after the child is reaped.
/// Declare immediately after `child` so Rust drops this guard (while the leader PID is still
/// unreaped) before dropping `child`.
struct ProcessGroupGuard {
    pid: Option<u32>,
}

impl ProcessGroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self { pid }
    }

    fn disarm(&mut self) {
        self.pid = None;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            kill_process_group(Some(pid));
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

impl WorktreeService {
    pub fn new(homedir: PathBuf, env: HashMap<String, String>) -> Self {
        let cowork_home = env
            .get("COWORK_HOME_OVERRIDE")
            .map(PathBuf::from)
            .unwrap_or_else(|| homedir.join(".cowork"));
        Self {
            cowork_home,
            env,
            git_timeout: DEFAULT_GIT_TIMEOUT,
        }
    }

    pub fn with_cowork_home(cowork_home: PathBuf, env: HashMap<String, String>) -> Self {
        Self {
            cowork_home,
            env,
            git_timeout: DEFAULT_GIT_TIMEOUT,
        }
    }

    /// Overrides the per-invocation git timeout (default [`DEFAULT_GIT_TIMEOUT`]).
    pub fn with_git_timeout(mut self, timeout: Duration) -> Self {
        self.git_timeout = timeout;
        self
    }

    pub fn worktrees_root(&self) -> PathBuf {
        self.cowork_home.join("worktrees")
    }

    async fn run_git(&self, cwd: &Path, args: &[&str]) -> ToolResult<String> {
        let mut cmd = Command::new("git");
        cmd.args(["-c", "core.fsmonitor=false"])
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(build_git_env(&self.env))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group so a timeout can take down hook / filter grandchildren too.
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|e| ToolError::Execution(format!("Failed to execute git: {e}")))?;
        let mut group_guard = ProcessGroupGuard::new(child.id());
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let wait_and_read = async {
            let (stdout, stderr) =
                tokio::try_join!(read_pipe(stdout_pipe), read_pipe(stderr_pipe))?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, stdout, stderr))
        };
        let (status, stdout, stderr) =
            match tokio::time::timeout(self.git_timeout, wait_and_read).await {
                Ok(res) => {
                    let (status, stdout, stderr) = res
                        .map_err(|e| ToolError::Execution(format!("Failed to execute git: {e}")))?;
                    group_guard.disarm();
                    (status, stdout, stderr)
                }
                Err(_) => {
                    // Kill the whole process group while `child` is still owned and unreaped,
                    // then give the child a brief moment to be reaped before returning.
                    drop(group_guard);
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
                    return Err(ToolError::Execution(format!(
                        "git {} failed: timed out after {}ms",
                        args.join(" "),
                        self.git_timeout.as_millis()
                    )));
                }
            };
        if !status.success() {
            return Err(ToolError::Execution(format_git_failure(
                args,
                &String::from_utf8_lossy(&stderr),
                &String::from_utf8_lossy(&stdout),
            )));
        }
        Ok(String::from_utf8_lossy(&stdout).trim().to_owned())
    }

    pub async fn detect_repo_root(&self, cwd: &Path) -> ToolResult<PathBuf> {
        let top = self.run_git(cwd, &["rev-parse", "--show-toplevel"]).await?;
        let p = PathBuf::from(top);
        Ok(fs::canonicalize(&p).unwrap_or(p))
    }

    /// TS `resolveCommit`: the ref must name an existing commit.
    async fn resolve_commit(&self, repo_root: &Path, safe_ref: &str) -> ToolResult<String> {
        let spec = format!("{safe_ref}^{{commit}}");
        self.run_git(repo_root, &["rev-parse", "--verify", &spec])
            .await
    }

    /// TS `validateBranchName`: [`assert_safe_ref`] plus `git check-ref-format --branch`.
    async fn validate_branch_name(&self, repo_root: &Path, raw: &str) -> ToolResult<String> {
        let branch_name = assert_safe_ref(raw)?;
        self.run_git(repo_root, &["check-ref-format", "--branch", &branch_name])
            .await?;
        Ok(branch_name)
    }

    pub async fn create_worktree(
        &self,
        opts: WorktreeCreateOptions,
    ) -> ToolResult<CreatedWorktree> {
        let repo_root = self.detect_repo_root(&opts.source_cwd).await?;
        let base_ref = assert_safe_ref(opts.base_ref.as_deref().unwrap_or("HEAD"))?;
        let base_commit = self.resolve_commit(&repo_root, &base_ref).await?;

        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let hint_slug = opts
            .title_hint
            .as_deref()
            .map(slugify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "session".to_owned());

        let branch_name = match opts.branch_name.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(raw) => self.validate_branch_name(&repo_root, raw).await?,
            None => format!("cowork/{hint_slug}-{short_id}"),
        };

        let repo_slug = repo_root
            .file_name()
            .map(|n| slugify(&n.to_string_lossy()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "repo".to_owned());

        let wt_root = self.worktrees_root();
        create_private_dir_all(&wt_root).map_err(|e| {
            ToolError::Execution(format!(
                "Failed to create worktrees directory '{}': {e}",
                wt_root.display()
            ))
        })?;
        harden_dir(&wt_root);
        let canon_wt_root = fs::canonicalize(&wt_root).map_err(|e| {
            ToolError::Execution(format!(
                "Failed to resolve worktrees directory '{}': {e}",
                wt_root.display()
            ))
        })?;
        let worktree_dir = canon_wt_root.join(format!("{repo_slug}-{hint_slug}-{short_id}"));
        assert_managed_path(&canon_wt_root, &worktree_dir)?;
        let wt_str = worktree_dir.to_string_lossy().into_owned();
        // Git for Windows rejects the verbatim prefix returned by fs::canonicalize.
        #[cfg(windows)]
        let wt_str = cowork_config::strip_windows_verbatim_prefix(&wt_str).unwrap_or(wt_str);

        self.run_git(
            &repo_root,
            &["worktree", "add", "-b", &branch_name, &wt_str, &base_commit],
        )
        .await?;
        let real_path = fs::canonicalize(&worktree_dir).map_err(|e| {
            ToolError::Execution(format!(
                "Failed to resolve worktree path '{}': {e}",
                worktree_dir.display()
            ))
        })?;
        assert_managed_path(&canon_wt_root, &real_path)?;

        Ok(CreatedWorktree {
            path: real_path,
            repo_root,
            branch_name,
            base_ref,
            base_commit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_ref_rules() {
        assert_eq!(assert_safe_ref("  main ").unwrap(), "main");
        assert!(assert_safe_ref("   ").is_err());
        assert!(assert_safe_ref("--force").is_err());
        assert!(assert_safe_ref("a\u{7f}b").is_err());
    }

    #[test]
    fn managed_path_containment() {
        let root = Path::new("/r/worktrees");
        assert!(is_path_inside(root, root));
        assert!(is_path_inside(root, Path::new("/r/worktrees/a")));
        assert!(!is_path_inside(root, Path::new("/r/worktrees2/a")));
        assert!(!is_path_inside(root, Path::new("/r/worktrees/../x")));
        assert!(!is_path_inside(root, Path::new("/r")));
        assert_eq!(
            assert_managed_path(root, Path::new("/elsewhere"))
                .unwrap_err()
                .to_string(),
            "Managed worktree path escaped ~/.cowork/worktrees"
        );
    }

    #[test]
    fn git_failure_formatting() {
        assert_eq!(format_git_failure(&["x"], "", "  "), "git x failed");
        assert_eq!(format_git_failure(&["x"], "", "out\n"), "git x failed: out");
        assert_eq!(
            format_git_failure(&["x"], " err ", "out"),
            "git x failed: err"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_run_git_kills_process_group() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let git = bin.join("git");
        let pid_file = tmp.path().join("child.pid");
        let pid_file_escaped = pid_file.to_string_lossy().replace('\'', "'\\''");
        fs::write(
            &git,
            format!("#!/bin/sh\nsleep 30 &\necho $! > '{pid_file_escaped}'\nwait\n"),
        )
        .unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
        );
        let env = HashMap::from([("PATH".to_owned(), path)]);
        let svc = WorktreeService::with_cowork_home(tmp.path().join("cowork"), env)
            .with_git_timeout(Duration::from_secs(30));

        let pid: libc::pid_t = tokio::select! {
            res = svc.run_git(tmp.path(), &["status"]) => {
                panic!("expected run_git to stay pending until cancelled, got {res:?}");
            }
            pid = async {
                for _ in 0..200 {
                    if let Ok(raw) = fs::read_to_string(&pid_file)
                        && raw.ends_with('\n')
                        && let Some(line) = raw.lines().next()
                        && let Ok(pid) = line.trim().parse::<libc::pid_t>()
                    {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                panic!("timed out waiting for fake git pid file");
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
            "grandchild {pid} must be killed when run_git is dropped"
        );
    }

    #[test]
    fn git_env_allowlist_strips_secrets_and_defaults_terminal_prompt() {
        let source = HashMap::from([
            ("PATH".to_owned(), "/custom/bin".to_owned()),
            ("home".to_owned(), "/home/alice".to_owned()),
            ("LC_ALL".to_owned(), "C".to_owned()),
            ("lc_ctype".to_owned(), "C.UTF-8".to_owned()),
            ("GIT_AUTHOR_NAME".to_owned(), "Alice".to_owned()),
            ("git_committer_email".to_owned(), "a@example.com".to_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
            ("SSH_AUTH_SOCK".to_owned(), "/tmp/agent.sock".to_owned()),
            ("GNUPGHOME".to_owned(), "/home/alice/.gnupg".to_owned()),
            ("SystemRoot".to_owned(), "C:\\Windows".to_owned()),
            (
                "COWORK_BROWSER_ACCESS_TOKEN".to_owned(),
                "tok-secret".to_owned(),
            ),
            ("COWORK_DESKTOP_PARENT_MANAGED".to_owned(), "1".to_owned()),
            (
                "COWORK_HOME_OVERRIDE".to_owned(),
                "/tmp/cowork-home".to_owned(),
            ),
            ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "sk-ant-secret".to_owned()),
            ("GIT_SSH_COMMAND".to_owned(), "evil".to_owned()),
            ("GIT_CONFIG_PARAMETERS".to_owned(), "'a=b'".to_owned()),
            ("LD_PRELOAD".to_owned(), "/tmp/evil.so".to_owned()),
        ]);

        let filtered: HashMap<String, String> = build_git_env(&source).into_iter().collect();
        for forbidden in [
            "COWORK_BROWSER_ACCESS_TOKEN",
            "COWORK_DESKTOP_PARENT_MANAGED",
            "COWORK_HOME_OVERRIDE",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_PARAMETERS",
            "LD_PRELOAD",
        ] {
            assert!(!filtered.contains_key(forbidden), "leaked {forbidden}");
        }
        assert_eq!(
            filtered.get("PATH").map(String::as_str),
            Some("/custom/bin")
        );
        assert_eq!(
            filtered.get("home").map(String::as_str),
            Some("/home/alice")
        );
        assert_eq!(filtered.get("LC_ALL").map(String::as_str), Some("C"));
        assert_eq!(
            filtered.get("lc_ctype").map(String::as_str),
            Some("C.UTF-8")
        );
        assert_eq!(
            filtered.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Alice")
        );
        assert_eq!(
            filtered.get("git_committer_email").map(String::as_str),
            Some("a@example.com")
        );
        assert_eq!(
            filtered.get("GIT_TERMINAL_PROMPT").map(String::as_str),
            Some("0")
        );

        let mut with_prompt = source;
        with_prompt.insert("git_terminal_prompt".to_owned(), "1".to_owned());
        let filtered_with_prompt: HashMap<String, String> =
            build_git_env(&with_prompt).into_iter().collect();
        assert_eq!(
            filtered_with_prompt
                .get("git_terminal_prompt")
                .map(String::as_str),
            Some("1")
        );
        assert!(!filtered_with_prompt.contains_key("GIT_TERMINAL_PROMPT"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_git_strips_secrets_from_child_env() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let git = bin.join("git");
        fs::write(&git, "#!/bin/sh\nenv\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
        );
        let env = HashMap::from([
            ("PATH".to_owned(), path),
            ("LC_ALL".to_owned(), "C".to_owned()),
            ("GIT_AUTHOR_NAME".to_owned(), "Tester".to_owned()),
            (
                "COWORK_BROWSER_ACCESS_TOKEN".to_owned(),
                "cowork-tok-should-not-leak".to_owned(),
            ),
            ("COWORK_DESKTOP_PARENT_MANAGED".to_owned(), "1".to_owned()),
            (
                "OPENAI_API_KEY".to_owned(),
                "sk-openai-should-not-leak".to_owned(),
            ),
        ]);
        let svc = WorktreeService::with_cowork_home(tmp.path().join("cowork"), env);
        let out = svc.run_git(tmp.path(), &["status"]).await.unwrap();
        assert!(!out.contains("COWORK_BROWSER_ACCESS_TOKEN"), "{out}");
        assert!(!out.contains("cowork-tok-should-not-leak"), "{out}");
        assert!(!out.contains("COWORK_DESKTOP_PARENT_MANAGED"), "{out}");
        assert!(!out.contains("OPENAI_API_KEY"), "{out}");
        assert!(!out.contains("sk-openai-should-not-leak"), "{out}");
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines.contains(&"GIT_TERMINAL_PROMPT=0"), "{out}");
        assert!(lines.contains(&"GIT_AUTHOR_NAME=Tester"), "{out}");
        assert!(lines.contains(&"LC_ALL=C"), "{out}");
    }
}
