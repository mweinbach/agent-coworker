//! Executable architecture and design-system invariants for `cowork-desktop`.
//!
//! Replaces prose rules previously duplicated across `AGENTS.md`, `agent_docs/desktop-ui.md`,
//! and `agent_docs/code-review-rules.md`.

use std::fs;
use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Returns only production (non-test, non-comment) code lines with 1-based line numbers.
fn production_code_lines(source: &str) -> Vec<(usize, &str)> {
    let mut result = Vec::new();
    let mut in_block_comment = false;
    for (idx, raw_line) in source.lines().enumerate() {
        let trimmed = raw_line.trim();
        // Stop scanning at inline unit-test modules (`#[cfg(test)] mod ...`).
        if trimmed == "#[cfg(test)]" {
            break;
        }
        if in_block_comment {
            if let Some(end) = trimmed.find("*/") {
                in_block_comment = false;
                let rest = trimmed[end + 2..].trim();
                if !rest.is_empty() && !rest.starts_with("//") {
                    result.push((idx + 1, rest));
                }
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        let code = match trimmed.find("//") {
            Some(pos) => trimmed[..pos].trim(),
            None => trimmed,
        };
        if !code.is_empty() {
            result.push((idx + 1, code));
        }
    }
    result
}

/// WebSocket-first thin-client boundary: `cowork-desktop` must communicate with the backend
/// exclusively over typed JSON-RPC (`cowork-protocol`) and shared config (`cowork-config`), never
/// link harness, server, tools, providers, storage, sandbox, MCP, inference, or JS VM crates.
#[test]
fn desktop_crate_stays_a_thin_client_without_backend_dependencies() {
    let cargo_toml = fs::read_to_string(crate_root().join("Cargo.toml"))
        .expect("read crates/cowork-desktop/Cargo.toml");
    let forbidden = [
        "cowork-env",
        "cowork-harness",
        "cowork-server",
        "cowork-tools",
        "cowork-providers",
        "cowork-inference",
        "cowork-mcp",
        "cowork-sandbox",
        "cowork-storage",
        "cowork-js-vm",
    ];
    let mut violations = Vec::new();
    for (idx, line) in cargo_toml.lines().enumerate() {
        let code = line.split('#').next().unwrap_or("").trim();
        for crate_name in forbidden {
            if code.starts_with(crate_name)
                && code[crate_name.len()..]
                    .chars()
                    .next()
                    .is_some_and(|ch| ch == ' ' || ch == '.' || ch == '=')
            {
                violations.push(format!("Cargo.toml:{}: forbids `{crate_name}`", idx + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "cowork-desktop must remain a thin client over cowork-protocol:\n{}",
        violations.join("\n")
    );
}

/// Design-system button rule: never use `ButtonVariant::Outline` in views (kit draws it clear
/// with an un-themed hairline ring); pick role helpers from `views::base` instead.
#[test]
fn views_never_use_button_variant_outline() {
    let views_dir = crate_root().join("src/views");
    let mut files = Vec::new();
    collect_rs_files(&views_dir, &mut files);
    files.sort();

    let mut violations = Vec::new();
    for path in files {
        if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read view file");
        for (line_no, code) in production_code_lines(&source) {
            if code.contains("ButtonVariant::Outline") {
                violations.push(format!("{}:{}: {code}", path.display(), line_no));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Use `views::base` role button helpers instead of `ButtonVariant::Outline`:\n{}",
        violations.join("\n")
    );
}

/// Design-system token rule: views consume semantic `ThemeTokens` / kit palette colors rather than
/// constructing literal RGB/RGBA/hex colors inline. Only the SVG color parser in
/// `views/preview/presentation.rs` is allowlisted.
#[test]
fn views_never_construct_literal_colors_outside_svg_parser() {
    let views_dir = crate_root().join("src/views");
    let mut files = Vec::new();
    collect_rs_files(&views_dir, &mut files);
    files.sort();

    let banned = [
        "Color::rgb(",
        "Color::rgba(",
        "Color::from_rgb",
        "Color::from_rgba",
        "Color::hex(",
        "srgb(",
        "srgba(",
    ];

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(crate_root())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.ends_with("/tests.rs") || rel == "src/views/preview/presentation.rs" {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read view file");
        for (line_no, code) in production_code_lines(&source) {
            for token in banned {
                // Skip identifiers like `color_to_katex_srgb(` whose name ends with `srgb(`.
                if let Some(pos) = code.find(token) {
                    let preceded_by_ident = pos > 0
                        && code.as_bytes()[pos - 1].is_ascii_alphanumeric()
                        || (pos > 0 && code.as_bytes()[pos - 1] == b'_');
                    if !preceded_by_ident {
                        violations
                            .push(format!("{rel}:{line_no}: forbidden `{token}` in `{code}`"));
                    }
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Route view colors through `ThemeTokens` in `src/theme.rs` instead of literal colors:\n{}",
        violations.join("\n")
    );
}
