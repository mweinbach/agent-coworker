//! Skills over MCP (`io.modelcontextprotocol/skills`, SEP-2640): servers expose Agent Skills
//! (a `SKILL.md` plus supporting files) through `skills/list` / `skills/get`, and their files
//! through `resources/read`.
//!
//! The host rules this module enforces:
//! - a skill's identity is (server, URI); names are labels only;
//! - loading needs the user's approval, bound to the skill's complete manifest (every file URI
//!   and digest), so any change to the manifest asks again;
//! - every file read is confined to the retained manifest and verified (byte size, SHA-256
//!   digest) before use, and `SKILL.md`'s frontmatter must match the entry field by field;
//! - files are read only when needed, never on listing or approval;
//! - `"resources": "dynamic"` skills (no manifest to verify) are declined.

use data_encoding::{BASE64, HEXLOWER};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub(crate) const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
pub(crate) const SKILLS_LIST: &str = "mcp_skills_list";
pub(crate) const SKILL_LOAD: &str = "mcp_skill_load";
pub(crate) const SKILL_READ_FILE: &str = "mcp_skill_read_file";
/// Hosts must support skills up to these sizes (and may refuse larger ones).
const MAX_SKILL_FILES: usize = 512;
const MAX_SKILL_BYTES: u64 = 16 * 1024 * 1024;

/// Whether a server's capabilities declare the skills extension.
pub(crate) fn declares_skills(capabilities: &Value) -> bool {
    capabilities
        .get("extensions")
        .and_then(|e| e.get(SKILLS_EXTENSION))
        .is_some()
}

/// One file of a skill's manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManifestFile {
    pub uri: String,
    /// Lowercase hex SHA-256 (the manifest's `sha256:` prefix removed).
    pub sha256: String,
    pub size: u64,
}

/// A skill entry as `skills/list` / `skills/get` return it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkillEntry {
    pub uri: String,
    pub frontmatter: Map<String, Value>,
    /// `None` for `"resources": "dynamic"`.
    pub files: Option<Vec<ManifestFile>>,
}

impl SkillEntry {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let uri = value.get("uri")?.as_str()?.to_owned();
        let frontmatter = value.get("frontmatter")?.as_object()?.clone();
        let files = match value.get("resources") {
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .filter_map(|item| {
                        let digest = item.get("digest")?.as_str()?;
                        Some(ManifestFile {
                            uri: item.get("uri")?.as_str()?.to_owned(),
                            sha256: digest.strip_prefix("sha256:")?.to_ascii_lowercase(),
                            size: item.get("size")?.as_u64()?,
                        })
                    })
                    .collect(),
            ),
            _ => None,
        };
        Some(Self {
            uri,
            frontmatter,
            files,
        })
    }

    pub(crate) fn name(&self) -> &str {
        self.frontmatter
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    pub(crate) fn description(&self) -> &str {
        self.frontmatter
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// The skill's root: its `SKILL.md` URI without the file name.
    pub(crate) fn root(&self) -> &str {
        self.uri
            .rsplit_once('/')
            .map_or(self.uri.as_str(), |(root, _)| root)
    }

    /// What the user's approval binds to: the server, the skill URI, and every file's URI and
    /// digest. Any change to the manifest changes it.
    pub(crate) fn approval_fingerprint(&self, server_identity: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(server_identity.as_bytes());
        hasher.update([0]);
        hasher.update(self.uri.as_bytes());
        let mut files: Vec<&ManifestFile> = self.files.iter().flatten().collect();
        files.sort_by(|a, b| a.uri.cmp(&b.uri));
        for file in files {
            hasher.update([0]);
            hasher.update(file.uri.as_bytes());
            hasher.update([1]);
            hasher.update(file.sha256.as_bytes());
        }
        HEXLOWER.encode(&hasher.finalize())
    }

    /// Why this skill cannot be loaded, if it cannot: dynamic content, a manifest without its
    /// `SKILL.md`, a name that does not match its directory, or one past the size limits.
    pub(crate) fn unloadable_reason(&self) -> Option<String> {
        let Some(files) = &self.files else {
            return Some(
                "it serves dynamic content, which cannot be verified against a manifest".to_owned(),
            );
        };
        if !files.iter().any(|f| f.uri == self.uri) {
            return Some("its manifest does not list its SKILL.md".to_owned());
        }
        if files.len() > MAX_SKILL_FILES
            || files.iter().map(|f| f.size).sum::<u64>() > MAX_SKILL_BYTES
        {
            return Some("it exceeds 512 files or 16 MiB".to_owned());
        }
        let dir = self.root().rsplit('/').next().unwrap_or("");
        if self.name().is_empty() || dir != self.name() {
            return Some(format!(
                "its name \"{}\" does not match its directory \"{dir}\"",
                self.name()
            ));
        }
        None
    }

    /// The manifest entry for `uri`.
    pub(crate) fn file(&self, uri: &str) -> Option<&ManifestFile> {
        self.files.iter().flatten().find(|f| f.uri == uri)
    }

    /// A supporting file's URI from a path relative to the skill root (or a full URI), when it
    /// is in the manifest.
    pub(crate) fn resolve(&self, path: &str) -> Option<String> {
        let path = path.trim();
        let candidate = if path.contains("://") {
            path.to_owned()
        } else {
            let relative = path.trim_start_matches("./");
            if relative.split('/').any(|seg| seg == ".." || seg.is_empty()) {
                return None;
            }
            format!("{}/{relative}", self.root())
        };
        self.file(&candidate).map(|f| f.uri.clone())
    }

    /// The manifest's supporting files as paths relative to the skill root.
    pub(crate) fn supporting_paths(&self) -> Vec<String> {
        let prefix = format!("{}/", self.root());
        self.files
            .iter()
            .flatten()
            .filter(|f| f.uri != self.uri)
            .map(|f| f.uri.strip_prefix(&prefix).unwrap_or(&f.uri).to_owned())
            .collect()
    }
}

/// The bytes a `resources/read` result carries for `uri` (text as UTF-8, blobs decoded), and its
/// MIME type.
pub(crate) fn resource_bytes(result: &Value, uri: &str) -> Option<(Vec<u8>, Option<String>)> {
    let contents = result.get("contents")?.as_array()?;
    let item = contents
        .iter()
        .find(|c| c.get("uri").and_then(Value::as_str) == Some(uri))
        .or_else(|| contents.first())?;
    let mime = item
        .get("mimeType")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(text) = item.get("text").and_then(Value::as_str) {
        return Some((text.as_bytes().to_vec(), mime));
    }
    let blob = item.get("blob").and_then(Value::as_str)?;
    BASE64
        .decode(blob.as_bytes())
        .ok()
        .map(|bytes| (bytes, mime))
}

/// Checks `bytes` against the manifest entry: size first, then SHA-256.
pub(crate) fn verify(file: &ManifestFile, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 != file.size {
        return Err(format!(
            "{} is {} bytes, but the manifest says {}",
            file.uri,
            bytes.len(),
            file.size
        ));
    }
    let digest = HEXLOWER.encode(&Sha256::digest(bytes));
    if digest != file.sha256 {
        return Err(format!("{} does not match its manifest digest", file.uri));
    }
    Ok(())
}

/// Splits `SKILL.md` into its YAML frontmatter and body.
fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = rest.strip_prefix("---")?;
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// Checks `SKILL.md`'s frontmatter against the entry's, field by field, and returns the body.
pub(crate) fn verify_frontmatter<'a>(entry: &SkillEntry, text: &'a str) -> Result<&'a str, String> {
    let (yaml, body) =
        split_frontmatter(text).ok_or("SKILL.md does not begin with YAML frontmatter")?;
    let parsed: Value = serde_saphyr::from_str(yaml)
        .map_err(|e| format!("SKILL.md frontmatter is invalid: {e}"))?;
    let parsed = parsed
        .as_object()
        .ok_or("SKILL.md frontmatter is not a mapping")?;
    if parsed != &entry.frontmatter {
        return Err("SKILL.md frontmatter does not match the skill entry".to_owned());
    }
    Ok(body)
}

/// The listing a model sees: identity, name and description per skill.
pub(crate) fn listing(entries: &[SkillEntry], next_cursor: Option<&str>) -> Value {
    let skills: Vec<Value> = entries
        .iter()
        .map(|e| {
            let mut item = json!({
                "uri": e.uri,
                "name": e.name(),
                "description": e.description(),
            });
            if let Some(reason) = e.unloadable_reason() {
                item["unavailable"] = json!(reason);
            }
            item
        })
        .collect();
    let mut out = json!({ "skills": skills });
    if let Some(cursor) = next_cursor {
        out["nextCursor"] = json!(cursor);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(bytes: &[u8]) -> String {
        format!("sha256:{}", HEXLOWER.encode(&Sha256::digest(bytes)))
    }

    const SKILL_MD: &str = "---\nname: code-review\ndescription: Review code using the team's checklist.\n---\n\n# Code review\n\nRead `references/checklist.md`, then review the diff.\n";
    const CHECKLIST: &str = "# Review checklist\n\nCheck correctness, tests, and compatibility.\n";

    fn entry() -> SkillEntry {
        SkillEntry::parse(&json!({
            "uri": "skill://code-review/SKILL.md",
            "frontmatter": { "name": "code-review", "description": "Review code using the team's checklist." },
            "resources": [
                { "uri": "skill://code-review/SKILL.md", "digest": sha(SKILL_MD.as_bytes()), "size": SKILL_MD.len() },
                { "uri": "skill://code-review/references/checklist.md", "digest": sha(CHECKLIST.as_bytes()), "size": CHECKLIST.len() }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn verifies_files_and_frontmatter_against_the_entry() {
        let e = entry();
        assert_eq!(e.unloadable_reason(), None);
        verify(e.file(&e.uri).unwrap(), SKILL_MD.as_bytes()).unwrap();
        let body = verify_frontmatter(&e, SKILL_MD).unwrap();
        assert!(body.contains("# Code review"));

        let tampered = SKILL_MD.replace("diff", "DIFF");
        assert!(verify(e.file(&e.uri).unwrap(), tampered.as_bytes()).is_err());
        let longer = format!("{SKILL_MD}x");
        assert!(
            verify(e.file(&e.uri).unwrap(), longer.as_bytes())
                .unwrap_err()
                .contains("bytes")
        );

        let other_fm = SKILL_MD.replace("team's checklist.", "anything.");
        assert!(verify_frontmatter(&e, &other_fm).is_err());
    }

    #[test]
    fn resolves_only_manifest_files_inside_the_skill() {
        let e = entry();
        assert_eq!(
            e.resolve("references/checklist.md").as_deref(),
            Some("skill://code-review/references/checklist.md")
        );
        assert_eq!(
            e.resolve("skill://code-review/references/checklist.md")
                .as_deref(),
            Some("skill://code-review/references/checklist.md")
        );
        assert_eq!(e.resolve("../other/SKILL.md"), None);
        assert_eq!(e.resolve("references/missing.md"), None);
        assert_eq!(e.supporting_paths(), vec!["references/checklist.md"]);
    }

    #[test]
    fn approval_binds_to_the_whole_manifest() {
        let e = entry();
        let mut changed = e.clone();
        changed.files.as_mut().unwrap()[1].sha256 = "00".repeat(32);
        assert_ne!(
            e.approval_fingerprint("srv"),
            changed.approval_fingerprint("srv")
        );
        assert_ne!(
            e.approval_fingerprint("srv"),
            e.approval_fingerprint("other")
        );
        assert_eq!(
            e.approval_fingerprint("srv"),
            entry().approval_fingerprint("srv")
        );
    }

    #[test]
    fn declines_dynamic_and_mismatched_skills() {
        let dynamic = SkillEntry::parse(&json!({
            "uri": "skill://gen/SKILL.md", "frontmatter": { "name": "gen", "description": "d" },
            "resources": "dynamic"
        }))
        .unwrap();
        assert!(dynamic.unloadable_reason().unwrap().contains("dynamic"));
        let mut renamed = entry();
        renamed
            .frontmatter
            .insert("name".to_owned(), json!("other"));
        assert!(
            renamed
                .unloadable_reason()
                .unwrap()
                .contains("does not match")
        );
    }
}
