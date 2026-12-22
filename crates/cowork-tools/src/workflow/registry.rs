use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use cowork_config::sync::RwLock;
use cowork_js_vm::{DEFAULT_INSPECTION_TIMEOUT_MS, inspect_workflow_source};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const WORKFLOW_DEFINITION_MAX_BYTES: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowDefinitionScope {
    Project,
    Global,
    Bundled,
}

impl WorkflowDefinitionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::Bundled => "bundled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCatalogEntry {
    pub name: String,
    pub description: String,
    pub phases: Vec<String>,
    pub scope: WorkflowDefinitionScope,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCatalogDiagnostic {
    pub name: String,
    pub scope: WorkflowDefinitionScope,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCatalogSnapshot {
    pub workflows: Vec<WorkflowCatalogEntry>,
    pub diagnostics: Vec<WorkflowCatalogDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorkflowExecutionDefinition {
    pub name: String,
    pub scope: WorkflowDefinitionScope,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct WorkflowRegistryPaths {
    pub project_cowork_dir: PathBuf,
    pub user_cowork_dir: PathBuf,
    pub built_in_dir: Option<PathBuf>,
}

pub fn is_valid_workflow_definition_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 80 {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
        return false;
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        if b == b'-' {
            if prev_hyphen {
                return false;
            }
            prev_hyphen = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_hyphen = false;
        } else {
            return false;
        }
    }
    true
}

pub fn assert_workflow_definition_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if !is_valid_workflow_definition_name(trimmed) {
        return Err(
            "workflow name must be 1-80 characters of lowercase letters, digits, and single hyphens"
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

fn workflow_definition_roots(
    paths: &WorkflowRegistryPaths,
) -> Vec<(WorkflowDefinitionScope, PathBuf)> {
    let mut out = vec![
        (
            WorkflowDefinitionScope::Project,
            paths.project_cowork_dir.join("workflows"),
        ),
        (
            WorkflowDefinitionScope::Global,
            paths.user_cowork_dir.join("workflows"),
        ),
    ];
    if let Some(ref built_in) = paths.built_in_dir {
        out.push((WorkflowDefinitionScope::Bundled, built_in.join("workflows")));
    }
    out
}

fn workflow_scope_base_dir(
    paths: &WorkflowRegistryPaths,
    scope: WorkflowDefinitionScope,
) -> Option<&Path> {
    match scope {
        WorkflowDefinitionScope::Project => Some(&paths.project_cowork_dir),
        WorkflowDefinitionScope::Global => Some(&paths.user_cowork_dir),
        WorkflowDefinitionScope::Bundled => paths.built_in_dir.as_deref(),
    }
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
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!(
            "failed stating workflow path {}: {e}",
            path.display()
        )),
    }
}

/// Ensures neither `base_dir` (e.g. `<workspace>/.cowork`) nor any component down to `target`
/// traverses a symbolic link or reparse point, and verifies canonical containment whenever
/// `base_dir` exists.
fn assert_unlinked_workflow_path(base_dir: &Path, target: &Path) -> Result<(), String> {
    let relative = target.strip_prefix(base_dir).map_err(|_| {
        format!(
            "workflow path {} escapes {}",
            target.display(),
            base_dir.display()
        )
    })?;

    let mut current = base_dir.to_path_buf();
    if is_symlink_or_reparse_point(&current)? {
        return Err(
            "workflow definition directory must be a real directory, not a symlink".to_owned(),
        );
    }
    for component in relative.components() {
        match component {
            Component::Normal(_) => current.push(component),
            _ => {
                return Err(format!(
                    "workflow path {} escapes {}",
                    target.display(),
                    base_dir.display()
                ));
            }
        }
        if is_symlink_or_reparse_point(&current)? {
            return Err(
                "workflow definition directory must be a real directory, not a symlink".to_owned(),
            );
        }
    }

    if let Ok(base_canon) = fs::canonicalize(base_dir) {
        let mut probe = target.to_path_buf();
        while !probe.exists() {
            if !probe.pop() || probe == base_dir {
                break;
            }
        }
        if let Ok(probe_canon) = fs::canonicalize(&probe)
            && !probe_canon.starts_with(&base_canon)
        {
            return Err(format!(
                "workflow path {} resolves outside {}",
                target.display(),
                base_dir.display()
            ));
        }
    }

    Ok(())
}

fn assert_safe_workflow_directory(base_dir: &Path, dir: &Path) -> Result<(), String> {
    assert_unlinked_workflow_path(base_dir, dir)?;
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                Err(
                    "workflow definition directory must be a real directory, not a symlink"
                        .to_owned(),
                )
            } else {
                Ok(())
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "failed stating workflow directory {}: {e}",
            dir.display()
        )),
    }
}

fn canonical_strictly_within(root: &Path, child: &Path) -> bool {
    if cfg!(windows) {
        let root_low = PathBuf::from(cowork_config::windows_path_compare_key(root));
        let child_low = PathBuf::from(cowork_config::windows_path_compare_key(child));
        child_low != root_low && child_low.starts_with(&root_low)
    } else {
        child != root && child.starts_with(root)
    }
}

fn read_definition_source(base_dir: &Path, path: &Path) -> Result<String, String> {
    assert_unlinked_workflow_path(base_dir, path)?;
    let base_canon = fs::canonicalize(base_dir).map_err(|e| {
        format!(
            "failed resolving workflow directory {}: {e}",
            base_dir.display()
        )
    })?;
    let expected = fs::symlink_metadata(path)
        .map_err(|e| format!("failed stating workflow file {}: {e}", path.display()))?;
    if expected.file_type().is_symlink() || !expected.is_file() {
        return Err("workflow definition must be a regular file, not a symlink".to_owned());
    }
    let max_bytes = WORKFLOW_DEFINITION_MAX_BYTES as u64;
    if expected.len() > max_bytes {
        return Err(format!(
            "workflow definition exceeds the {WORKFLOW_DEFINITION_MAX_BYTES}-byte limit"
        ));
    }

    let file = crate::fs_tools::open_no_follow(path).map_err(|e| {
        if crate::fs_tools::is_symlink_open_error(&e) {
            "workflow definition must be a regular file, not a symlink".to_owned()
        } else {
            format!("failed reading {}: {e}", path.display())
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed stating workflow file {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err("workflow definition must be a regular file, not a symlink".to_owned());
    }
    if !cowork_storage::safe_open::same_file_identity(&expected, &meta) {
        return Err("workflow definition changed while it was being opened".to_owned());
    }
    let real = crate::fs_tools::opened_file_real_path(&file, path)
        .map_err(|e| format!("failed verifying workflow file {}: {e}", path.display()))?;
    if !canonical_strictly_within(&base_canon, &real) {
        return Err(format!(
            "workflow path {} resolves outside {}",
            path.display(),
            base_dir.display()
        ));
    }
    crate::fs_tools::restore_blocking_mode(&file);
    if meta.len() > max_bytes {
        return Err(format!(
            "workflow definition exceeds the {WORKFLOW_DEFINITION_MAX_BYTES}-byte limit"
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    if bytes.len() > WORKFLOW_DEFINITION_MAX_BYTES {
        return Err(format!(
            "workflow definition exceeds the {WORKFLOW_DEFINITION_MAX_BYTES}-byte limit"
        ));
    }
    String::from_utf8(bytes).map_err(|e| format!("failed reading {}: {e}", path.display()))
}

fn list_names_in_dir(base_dir: &Path, dir: &Path) -> Vec<String> {
    if assert_safe_workflow_directory(base_dir, dir).is_err() {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() || ft.is_symlink() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = name_str.strip_suffix(".ts") else {
            continue;
        };
        if is_valid_workflow_definition_name(stem) {
            names.push(stem.to_owned());
        }
    }
    names.sort();
    names
}

#[derive(Clone)]
struct CachedWorkflowMeta {
    name: String,
    description: String,
    phases: Vec<String>,
}

static WORKFLOW_INSPECTION_CACHE: LazyLock<
    RwLock<HashMap<String, Result<CachedWorkflowMeta, String>>>,
> = LazyLock::new(|| RwLock::new(HashMap::new()));

async fn inspect_workflow_meta_cached(source: &str) -> Result<CachedWorkflowMeta, String> {
    const MAX_CACHED_WORKFLOWS: usize = 128;
    if let Some(hit) = WORKFLOW_INSPECTION_CACHE.read().get(source).cloned() {
        return hit;
    }
    let result = inspect_workflow_source(source, DEFAULT_INSPECTION_TIMEOUT_MS)
        .await
        .map(|inspected| CachedWorkflowMeta {
            name: inspected.meta.name,
            description: inspected.meta.description,
            phases: inspected.meta.phases,
        })
        .map_err(|issues| {
            issues
                .into_iter()
                .map(|i| format!("{}: {}", i.path, i.message))
                .collect::<Vec<_>>()
                .join("; ")
        });
    let mut cache = WORKFLOW_INSPECTION_CACHE.write();
    if cache.len() >= MAX_CACHED_WORKFLOWS {
        cache.clear();
    }
    cache.insert(source.to_owned(), result.clone());
    result
}

async fn inspect_definition(
    name: &str,
    scope: WorkflowDefinitionScope,
    base_dir: &Path,
    path: &Path,
) -> Result<(WorkflowCatalogEntry, String), String> {
    let source = read_definition_source(base_dir, path)?;
    let meta = inspect_workflow_meta_cached(&source).await?;
    if meta.name != name {
        return Err(format!(
            "workflow filename/name mismatch: expected meta.name \"{name}\", found \"{}\"",
            meta.name
        ));
    }
    Ok((
        WorkflowCatalogEntry {
            name: name.to_owned(),
            description: meta.description,
            phases: meta.phases,
            scope,
            path: path.to_string_lossy().into_owned(),
        },
        source,
    ))
}

pub async fn list_workflow_definitions(paths: &WorkflowRegistryPaths) -> WorkflowCatalogSnapshot {
    let mut selected = BTreeMap::<String, (WorkflowDefinitionScope, PathBuf, PathBuf)>::new();
    for (scope, root_dir) in workflow_definition_roots(paths) {
        let Some(base_dir) = workflow_scope_base_dir(paths, scope) else {
            continue;
        };
        for name in list_names_in_dir(base_dir, &root_dir) {
            selected.entry(name.clone()).or_insert_with(|| {
                (
                    scope,
                    base_dir.to_path_buf(),
                    root_dir.join(format!("{name}.ts")),
                )
            });
        }
    }

    let mut workflows = Vec::new();
    let mut diagnostics = Vec::new();
    for (name, (scope, base_dir, file_path)) in selected {
        match inspect_definition(&name, scope, &base_dir, &file_path).await {
            Ok((entry, _)) => workflows.push(entry),
            Err(message) => diagnostics.push(WorkflowCatalogDiagnostic {
                name,
                scope,
                path: file_path.to_string_lossy().into_owned(),
                message,
            }),
        }
    }

    WorkflowCatalogSnapshot {
        workflows,
        diagnostics,
    }
}

pub async fn resolve_workflow_definition_for_execution(
    paths: &WorkflowRegistryPaths,
    raw_name: &str,
) -> Result<ResolvedWorkflowExecutionDefinition, String> {
    let safe_name = assert_workflow_definition_name(raw_name)?;
    for (scope, root_dir) in workflow_definition_roots(paths) {
        let Some(base_dir) = workflow_scope_base_dir(paths, scope) else {
            continue;
        };
        assert_safe_workflow_directory(base_dir, &root_dir)?;
        let target_path = root_dir.join(format!("{safe_name}.ts"));
        if target_path.exists() || fs::symlink_metadata(&target_path).is_ok() {
            let source = read_definition_source(base_dir, &target_path)?;
            return Ok(ResolvedWorkflowExecutionDefinition {
                name: safe_name,
                scope,
                path: target_path.to_string_lossy().into_owned(),
                source,
            });
        }
    }
    Err(format!("saved workflow \"{safe_name}\" was not found"))
}

pub async fn save_workflow_definition(
    paths: &WorkflowRegistryPaths,
    raw_name: &str,
    scope: WorkflowDefinitionScope,
    raw_source: &str,
    overwrite: bool,
) -> Result<WorkflowCatalogEntry, String> {
    if scope == WorkflowDefinitionScope::Bundled {
        return Err("workflow scope \"bundled\" is not writable".to_owned());
    }
    let name = assert_workflow_definition_name(raw_name)?;
    let source = format!("{}\n", raw_source.trim_end());
    if source.len() > WORKFLOW_DEFINITION_MAX_BYTES {
        return Err(format!(
            "workflow definition exceeds the {WORKFLOW_DEFINITION_MAX_BYTES}-byte limit"
        ));
    }

    let inspected = inspect_workflow_source(&source, DEFAULT_INSPECTION_TIMEOUT_MS)
        .await
        .map_err(|issues| {
            issues
                .into_iter()
                .map(|i| format!("{}: {}", i.path, i.message))
                .collect::<Vec<_>>()
                .join("; ")
        })?;
    if inspected.meta.name != name {
        return Err(format!(
            "workflow save name must match meta.name: expected \"{name}\", found \"{}\"",
            inspected.meta.name
        ));
    }

    let (base_dir, root_dir) = match scope {
        WorkflowDefinitionScope::Project => (
            &paths.project_cowork_dir,
            paths.project_cowork_dir.join("workflows"),
        ),
        WorkflowDefinitionScope::Global => (
            &paths.user_cowork_dir,
            paths.user_cowork_dir.join("workflows"),
        ),
        WorkflowDefinitionScope::Bundled => unreachable!(),
    };

    // Enforce full symlink confinement (including `<workspace>/.cowork` itself) BEFORE creating
    // any directories, and re-verify afterwards.
    assert_safe_workflow_directory(base_dir, &root_dir)?;
    fs::create_dir_all(&root_dir).map_err(|e| {
        format!(
            "failed creating workflow directory {}: {e}",
            root_dir.display()
        )
    })?;
    assert_safe_workflow_directory(base_dir, &root_dir)?;
    let target_path = root_dir.join(format!("{name}.ts"));
    assert_unlinked_workflow_path(base_dir, &target_path)?;

    if !overwrite {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!(
                        "workflow \"{name}\" already exists in {} scope; pass overwrite:true to replace it",
                        scope.as_str()
                    )
                } else {
                    format!("failed creating workflow file {}: {e}", target_path.display())
                }
            })?;
        f.write_all(source.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                format!(
                    "failed writing workflow file {}: {e}",
                    target_path.display()
                )
            })?;
    } else {
        if let Ok(existing) = fs::symlink_metadata(&target_path)
            && (existing.file_type().is_symlink() || !existing.is_file())
        {
            return Err(
                "refusing to overwrite a workflow path that is not a regular file".to_owned(),
            );
        }
        let temp_path = root_dir.join(format!(".{name}.{}.tmp", Uuid::new_v4()));
        let write_res = (|| -> Result<(), String> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|e| format!("failed creating temp workflow file: {e}"))?;
            f.write_all(source.as_bytes())
                .and_then(|_| f.sync_all())
                .map_err(|e| format!("failed writing temp workflow file: {e}"))?;
            assert_safe_workflow_directory(base_dir, &root_dir)?;
            assert_unlinked_workflow_path(base_dir, &target_path)?;
            if let Ok(existing) = fs::symlink_metadata(&target_path)
                && (existing.file_type().is_symlink() || !existing.is_file())
            {
                return Err(
                    "refusing to overwrite a workflow path that is not a regular file".to_owned(),
                );
            }
            fs::rename(&temp_path, &target_path)
                .map_err(|e| format!("failed replacing workflow file: {e}"))?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
    }

    Ok(WorkflowCatalogEntry {
        name,
        description: inspected.meta.description,
        phases: inspected.meta.phases,
        scope,
        path: target_path.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_definition_source_enforces_size_limit_and_rejects_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join(".cowork");
        let wf_dir = base.join("workflows");
        fs::create_dir_all(&wf_dir).unwrap();

        let exact = wf_dir.join("exact.ts");
        let exact_body = "a".repeat(WORKFLOW_DEFINITION_MAX_BYTES);
        fs::write(&exact, &exact_body).unwrap();
        assert_eq!(read_definition_source(&base, &exact).unwrap(), exact_body);

        let oversized = wf_dir.join("oversized.ts");
        let f = fs::File::create(&oversized).unwrap();
        f.set_len(WORKFLOW_DEFINITION_MAX_BYTES as u64 + 1).unwrap();
        drop(f);
        let err = read_definition_source(&base, &oversized).unwrap_err();
        assert!(err.contains("exceeds"), "{err}");

        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.ts");
            fs::write(&outside, "export const x = 1;").unwrap();
            let link = wf_dir.join("link.ts");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let err = read_definition_source(&base, &link).unwrap_err();
            assert!(err.contains("symlink"), "{err}");
        }
    }
}
