use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::sync::Mutex;

const RESULT_OPEN: &str = "<workflow_result>";
const RESULT_CLOSE: &str = "</workflow_result>";
/// Maximum workflow replay journal size read into memory on resume (`64 MiB`).
const MAX_WORKFLOW_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowJournalEntry {
    pub index: usize,
    pub digest: String,
    pub phase: Option<String>,
    pub label: Option<String>,
    pub result: Value,
    pub agent_id: Option<String>,
    pub usd_cost: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct WorkflowJournalOpenOptions {
    pub project_cowork_dir: PathBuf,
    pub run_id: String,
    pub resume_from_run_id: Option<String>,
    pub persist: bool,
}

pub fn assert_safe_workflow_run_id(run_id: &str) -> Result<String, String> {
    let trimmed = run_id.trim();
    let valid = trimmed.strip_prefix("wf_").is_some_and(|rest| {
        let bytes = rest.as_bytes();
        (1..=64).contains(&bytes.len())
            && bytes[0].is_ascii_alphanumeric()
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    if !valid {
        return Err(format!(
            "invalid workflow run id \"{run_id}\": expected wf_ followed by letters, digits, _ or -"
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn workflow_run_dir(project_cowork_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    let safe_id = assert_safe_workflow_run_id(run_id)?;
    let root = project_cowork_dir.join("workflows").join("runs");
    let candidate = root.join(&safe_id);
    let rel = candidate
        .strip_prefix(&root)
        .map_err(|_| format!("workflow run id escapes the runs directory: {run_id}"))?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!(
            "workflow run id escapes the runs directory: {run_id}"
        ));
    }
    Ok(candidate)
}

/// Deterministic canonical JSON serializer matching `src/workflows/journal.ts` (`canonicalize`).
pub fn canonicalize_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    if f.fract() == 0.0 && f.abs() < (i64::MAX as f64) {
                        format!("{}", f as i64)
                    } else {
                        f.to_string()
                    }
                } else {
                    "null".to_owned()
                }
            } else {
                "null".to_owned()
            }
        }
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => {
            let joined = items
                .iter()
                .map(canonicalize_json)
                .collect::<Vec<_>>()
                .join(",");
            format!("[{joined}]")
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let joined = keys
                .into_iter()
                .map(|k| {
                    let key_json = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned());
                    let val_json = canonicalize_json(&map[k]);
                    format!("{key_json}:{val_json}")
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{joined}}}")
        }
    }
}

pub fn hash_workflow_args(args: &Value) -> String {
    let effective = if args.is_null() { &json!({}) } else { args };
    let canonical = canonicalize_json(effective);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

pub fn digest_agent_call(args_hash: &str, prompt: &str, opts: &Value) -> String {
    let envelope = json!({
        "argsHash": args_hash,
        "prompt": prompt,
        "opts": opts,
    });
    let canonical = canonicalize_json(&envelope);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

fn is_symlink_or_reparse_point(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Ok(true);
                }
            }
            Ok(meta.file_type().is_symlink())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!(
            "failed inspecting workflow path {}: {err}",
            path.display()
        )),
    }
}

/// Ensures neither `project_cowork_dir` (e.g. `<workspace>/.cowork`) nor any component below it
/// up to `target` traverses a symbolic link or reparse point, and verifies canonical containment
/// whenever `project_cowork_dir` exists.
pub fn ensure_unlinked_cowork_path(project_cowork_dir: &Path, target: &Path) -> Result<(), String> {
    let refuse = |what: &Path| {
        format!(
            "refusing to follow symbolic link in workflow path {} (at {})",
            target.display(),
            what.display()
        )
    };
    let relative = target.strip_prefix(project_cowork_dir).map_err(|_| {
        format!(
            "workflow path {} escapes {}",
            target.display(),
            project_cowork_dir.display()
        )
    })?;

    let mut current = project_cowork_dir.to_path_buf();
    if is_symlink_or_reparse_point(&current)? {
        return Err(refuse(&current));
    }
    for component in relative.components() {
        match component {
            Component::Normal(_) => current.push(component),
            _ => return Err(refuse(target)),
        }
        if is_symlink_or_reparse_point(&current)? {
            return Err(refuse(&current));
        }
    }

    if let Ok(root_canon) = fs::canonicalize(project_cowork_dir) {
        // Walk up to the deepest existing ancestor of `target` and verify canonical containment.
        let mut probe = target.to_path_buf();
        while !probe.exists() {
            if !probe.pop() || probe == project_cowork_dir {
                break;
            }
        }
        if let Ok(probe_canon) = fs::canonicalize(&probe)
            && !probe_canon.starts_with(&root_canon)
        {
            return Err(format!(
                "workflow path {} resolves outside {}",
                target.display(),
                project_cowork_dir.display()
            ));
        }
    }

    Ok(())
}

/// Append-only run journal backing `resumeFromRunId` order-independent multiset replay.
pub struct WorkflowJournal {
    project_cowork_dir: Option<PathBuf>,
    file_path: Option<PathBuf>,
    cached: Mutex<HashMap<String, VecDeque<WorkflowJournalEntry>>>,
    write_lock: tokio::sync::Mutex<()>,
}

impl WorkflowJournal {
    pub async fn open(opts: WorkflowJournalOpenOptions) -> Result<Self, String> {
        if !opts.persist {
            return Ok(Self {
                project_cowork_dir: None,
                file_path: None,
                cached: Mutex::new(HashMap::new()),
                write_lock: tokio::sync::Mutex::new(()),
            });
        }
        let project_cowork_dir = opts.project_cowork_dir;
        let dir = workflow_run_dir(&project_cowork_dir, &opts.run_id)?;
        let prior_dir = match opts.resume_from_run_id.as_deref() {
            Some(resume_id) => Some(workflow_run_dir(&project_cowork_dir, resume_id)?),
            None => None,
        };
        let cowork_dir_for_blocking = project_cowork_dir.clone();

        let (file_path, prior_entries) =
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                let journal_file = dir.join("journal.jsonl");
                ensure_unlinked_cowork_path(&cowork_dir_for_blocking, &journal_file)?;
                if let Some(ref pdir) = prior_dir {
                    ensure_unlinked_cowork_path(
                        &cowork_dir_for_blocking,
                        &pdir.join("journal.jsonl"),
                    )?;
                }
                fs::create_dir_all(&dir).map_err(|e| {
                    format!(
                        "failed creating workflow run directory {}: {e}",
                        dir.display()
                    )
                })?;
                ensure_unlinked_cowork_path(&cowork_dir_for_blocking, &journal_file)?;
                let entries = match prior_dir {
                    Some(ref pdir) => read_journal_entries(&pdir.join("journal.jsonl")),
                    None => Vec::new(),
                };
                Ok((journal_file, entries))
            })
            .await
            .map_err(|e| format!("workflow journal open join error: {e}"))??;

        let mut buckets: HashMap<String, Vec<WorkflowJournalEntry>> = HashMap::new();
        for entry in prior_entries {
            buckets.entry(entry.digest.clone()).or_default().push(entry);
        }
        let mut cached = HashMap::with_capacity(buckets.len());
        for (digest, mut list) in buckets {
            list.sort_by_key(|e| e.index);
            cached.insert(digest, VecDeque::from(list));
        }

        Ok(Self {
            project_cowork_dir: Some(project_cowork_dir),
            file_path: Some(file_path),
            cached: Mutex::new(cached),
            write_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn lookup(&self, digest: &str) -> Option<WorkflowJournalEntry> {
        let mut guard = self.cached.lock();
        let bucket = guard.get_mut(digest)?;
        let next = bucket.pop_front();
        if bucket.is_empty() {
            guard.remove(digest);
        }
        next
    }

    pub async fn append(&self, entry: &WorkflowJournalEntry) -> Result<(), String> {
        let (Some(cowork_dir), Some(path)) = (&self.project_cowork_dir, &self.file_path) else {
            return Ok(());
        };
        let mut line = serde_json::to_string(entry)
            .map_err(|e| format!("failed serializing workflow journal entry: {e}"))?;
        line.push('\n');

        let _guard = self.write_lock.lock().await;
        let cowork_dir_cloned = cowork_dir.clone();
        let path_cloned = path.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            ensure_unlinked_cowork_path(&cowork_dir_cloned, &path_cloned)?;
            match fs::symlink_metadata(&path_cloned) {
                Ok(meta) if !meta.is_file() => {
                    return Err(format!(
                        "refusing to write non-regular workflow journal {}",
                        path_cloned.display()
                    ));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!(
                        "failed inspecting workflow journal {}: {e}",
                        path_cloned.display()
                    ));
                }
            }
            let mut opts = OpenOptions::new();
            opts.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let mut file = opts.open(&path_cloned).map_err(|e| {
                format!(
                    "failed opening workflow journal {}: {e}",
                    path_cloned.display()
                )
            })?;
            let meta = file.metadata().map_err(|e| {
                format!(
                    "failed inspecting workflow journal {}: {e}",
                    path_cloned.display()
                )
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "refusing to write non-regular workflow journal {}",
                    path_cloned.display()
                ));
            }
            file.write_all(line.as_bytes())
                .and_then(|_| file.flush())
                .map_err(|e| {
                    format!(
                        "failed appending workflow journal {}: {e}",
                        path_cloned.display()
                    )
                })
        })
        .await
        .map_err(|e| format!("workflow journal write join error: {e}"))?
    }

    pub async fn flush(&self) -> Result<(), String> {
        let _guard = self.write_lock.lock().await;
        Ok(())
    }
}

fn read_journal_entries(file_path: &Path) -> Vec<WorkflowJournalEntry> {
    read_journal_entries_bounded(file_path, MAX_WORKFLOW_JOURNAL_BYTES)
}

fn read_journal_entries_bounded(file_path: &Path, max_bytes: u64) -> Vec<WorkflowJournalEntry> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(file) = opts.open(file_path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > max_bytes {
        return Vec::new();
    }
    let cap = usize::try_from(meta.len().min(max_bytes)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap.min(1 << 20));
    if file
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    if bytes.len() as u64 > max_bytes {
        return Vec::new();
    }
    let Ok(raw) = String::from_utf8(bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<WorkflowJournalEntry>(trimmed) {
            Ok(entry) => {
                if entry
                    .agent_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("dry-"))
                    && entry
                        .result
                        .as_str()
                        .is_some_and(|s| s.starts_with("[dry-run] "))
                {
                    continue;
                }
                out.push(entry);
            }
            Err(_) => {
                // A torn final line (process killed mid-write) truncates the replay prefix
                // cleanly rather than failing the resume outright.
                break;
            }
        }
    }
    out
}

pub fn build_schema_system_instruction() -> String {
    [
        "## Workflow structured-output mode",
        "",
        "This call is consumed by a workflow JSON-schema validator.",
        &format!("Return exactly one {RESULT_OPEN}...{RESULT_CLOSE} block and nothing else."),
        "The workflow output contract in the user message replaces role-level final-response and report-footer instructions for this call.",
        "Do not emit prose, markdown fences, an \"Answer\" prefix, or an <agent_report> block.",
    ]
    .join("\n")
}

pub fn build_schema_instruction(schema: &Value) -> String {
    let pretty = serde_json::to_string_pretty(schema).unwrap_or_else(|_| "{}".to_owned());
    [
        "",
        "## Required output format",
        "",
        &format!("Reply with ONLY one {RESULT_OPEN}...{RESULT_CLOSE} block containing"),
        "a single JSON value that validates against this JSON Schema:",
        "",
        "```json",
        &pretty,
        "```",
        "",
        &format!("Example: {RESULT_OPEN}{{\"field\": \"value\"}}{RESULT_CLOSE}"),
        "",
        "Write nothing before or after the block. Do not wrap it in a code fence or add an <agent_report> footer.",
    ]
    .join("\n")
}

pub fn build_repair_instruction(issues: &[String]) -> String {
    let mut lines = vec![
        format!("Your {RESULT_OPEN} block did not validate. Problems:"),
        String::new(),
    ];
    for issue in issues {
        lines.push(format!("- {issue}"));
    }
    lines.push(String::new());
    lines.push(format!(
        "Reply with ONLY a corrected {RESULT_OPEN}...{RESULT_CLOSE} block. No other text."
    ));
    lines.join("\n")
}

pub fn extract_result_envelope(text: Option<&str>) -> Option<String> {
    let raw = text?;
    let open = raw.rfind(RESULT_OPEN)?;
    let start = open + RESULT_OPEN.len();
    let tail = &raw[start..];
    let body = match tail.find(RESULT_CLOSE) {
        Some(close_offset) => &tail[..close_offset],
        None => tail,
    };
    let trimmed = body.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SchemaValidation {
    Ok(Value),
    Invalid(Vec<String>),
}

impl SchemaValidation {
    pub fn ok_value(&self) -> Option<&Value> {
        match self {
            Self::Ok(v) => Some(v),
            Self::Invalid(_) => None,
        }
    }

    pub fn issues(&self) -> &[String] {
        match self {
            Self::Ok(_) => &[],
            Self::Invalid(issues) => issues,
        }
    }
}

/// Validates a child's extracted `<workflow_result>` JSON envelope against a caller-supplied
/// JSON Schema via `jsonschema`. Returns `Err(...)` only when the schema itself is malformed.
pub fn validate_against_json_schema(
    schema: &Value,
    raw_envelope: Option<&str>,
) -> Result<SchemaValidation, String> {
    if !schema.is_object() {
        return Err(
            "workflow agent schema is not a usable JSON Schema: schema must be an object"
                .to_owned(),
        );
    }
    let validator = jsonschema::validator_for(schema)
        .map_err(|e| format!("workflow agent schema is not a usable JSON Schema: {e}"))?;

    let Some(envelope) = raw_envelope else {
        return Ok(SchemaValidation::Invalid(vec![format!(
            "no {RESULT_OPEN} block was found in the final message"
        )]));
    };

    let parsed: Value = match serde_json::from_str(envelope) {
        Ok(v) => v,
        Err(e) => {
            return Ok(SchemaValidation::Invalid(vec![format!(
                "the block was not valid JSON: {e}"
            )]));
        }
    };

    let mut issues = Vec::new();
    for err in validator.iter_errors(&parsed) {
        let loc = err.instance_path().to_string();
        let path = if loc.is_empty() {
            "(root)".to_owned()
        } else {
            loc.trim_start_matches('/').replace('/', ".")
        };
        issues.push(format!("{path}: {err}"));
    }

    if issues.is_empty() {
        Ok(SchemaValidation::Ok(parsed))
    } else {
        Ok(SchemaValidation::Invalid(issues))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> WorkflowJournalEntry {
        WorkflowJournalEntry {
            index: 0,
            digest: "abc".to_owned(),
            phase: None,
            label: Some("step".to_owned()),
            result: json!({"ok": true}),
            agent_id: Some("agent-1".to_owned()),
            usd_cost: Some(0.01),
        }
    }

    #[tokio::test]
    async fn journal_read_and_append_enforce_bounds_and_regular_files() {
        let tmp = tempfile::tempdir().unwrap();
        let entry = sample_entry();
        let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
        let file = tmp.path().join("journal.jsonl");
        fs::write(&file, &line).unwrap();

        assert_eq!(
            read_journal_entries_bounded(&file, line.len() as u64),
            vec![entry]
        );
        assert!(read_journal_entries_bounded(&file, line.len() as u64 - 1).is_empty());

        let dir = tmp.path().join("dir.jsonl");
        fs::create_dir(&dir).unwrap();
        assert!(read_journal_entries_bounded(&dir, MAX_WORKFLOW_JOURNAL_BYTES).is_empty());

        #[cfg(unix)]
        {
            let link = tmp.path().join("link.jsonl");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(read_journal_entries_bounded(&link, MAX_WORKFLOW_JOURNAL_BYTES).is_empty());

            let cowork_dir = tmp.path().join(".cowork");
            let journal = WorkflowJournal::open(WorkflowJournalOpenOptions {
                project_cowork_dir: cowork_dir.clone(),
                run_id: "wf_append_symlink".to_owned(),
                resume_from_run_id: None,
                persist: true,
            })
            .await
            .unwrap();
            let outside = tmp.path().join("outside.jsonl");
            fs::write(&outside, "").unwrap();
            let target = workflow_run_dir(&cowork_dir, "wf_append_symlink")
                .unwrap()
                .join("journal.jsonl");
            std::os::unix::fs::symlink(&outside, &target).unwrap();
            assert!(journal.append(&sample_entry()).await.is_err());
            assert!(fs::read_to_string(&outside).unwrap().is_empty());
        }
    }
}
