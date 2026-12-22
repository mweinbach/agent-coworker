//! Office and PDF tools are deferred, so plain requests have to find them.

use std::fs;

use cowork_config::ProviderName;
use cowork_tools::{
    CANONICAL_BUILTIN_TOOL_IDS, SearchableToolEntry, ToolExecutionContext, create_builtin_tools,
    score_and_paginate_tools,
};
use serde_json::Value;

#[test]
fn plain_requests_find_the_office_and_pdf_tools_first() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::Openai, "gpt-5.4");
    let tools: Vec<SearchableToolEntry> = create_builtin_tools(&ctx)
        .values()
        .map(|tool| SearchableToolEntry {
            name: tool.name().to_owned(),
            description: tool.description().to_owned(),
            input_schema: Value::Null,
        })
        .collect();

    for (query, prefix) in [
        ("excel", "sheet_"),
        ("excel spreadsheet", "sheet_"),
        ("edit xlsx cells", "sheet_"),
        ("csv workbook formulas", "sheet_"),
        ("word document", "doc_"),
        ("read docx", "doc_"),
        ("create word document", "doc_"),
        ("powerpoint slides", "slides_"),
        ("pptx presentation", "slides_"),
        ("create a deck", "slides_"),
        ("convert to pdf", "office_to_pdf"),
        ("docx to pdf", "office_to_pdf"),
        ("merge pdf pages", "pdf_pages"),
        ("fill pdf form", "pdf_forms"),
        ("redact pdf", "pdf_redact"),
    ] {
        // The tools of a format that is not in this build cannot be found.
        if !CANONICAL_BUILTIN_TOOL_IDS
            .iter()
            .any(|name| name.starts_with(prefix))
        {
            continue;
        }
        let (_, found) = score_and_paginate_tools(&tools, query, 5, 0, &[]);
        assert!(
            found.first().is_some_and(|name| name.starts_with(prefix)),
            "{query:?} should find {prefix} first: {found:?}"
        );
    }
}
