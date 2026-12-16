use super::*;
use crate::catalog::{DeferredToolCatalog, create_builtin_tools};
use crate::code_mode_tool::CodeModeTool;
use crate::context::{ApprovalDecisionRequest, ApprovalHandler};
use crate::overflow::maybe_spill_tool_output_with_inner;
use cowork_config::ProviderName;
use cowork_visualization::{HtmlDocument, has_html_kind_marker};
use std::fs;
use std::sync::Arc;

const WIDGET_HTML: &str = r#"<div id="counter"><button onclick="n++;this.textContent=n">0</button></div><script>let n=0;</script>"#;
const FULL_DOC_HTML: &str = r#"<!doctype html><html><head><title>Orbital Sim</title><style>body{background:#111;color:#eee}</style></head><body><canvas id="c" width="600" height="300"></canvas><script>console.log('ok')</script></body></html>"#;

fn setup() -> (tempfile::TempDir, ToolExecutionContext) {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let home = tmp.path().join("home");
    fs::create_dir(&ws).unwrap();
    fs::create_dir(&home).unwrap();
    let ctx = ToolExecutionContext::new_for_tests(
        fs::canonicalize(home).unwrap(),
        fs::canonicalize(ws).unwrap(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    (tmp, ctx)
}

async fn run(ctx: &ToolExecutionContext, args: Value) -> ToolResult<ToolOutput> {
    create_builtin_tools(ctx)["visualize"]
        .execute(args.as_object().unwrap().clone(), ctx)
        .await
}

fn extract_id(output: &ToolOutput) -> String {
    let text = match output {
        ToolOutput::Json(Value::String(s)) => s.clone(),
        other => other.as_text().expect("text output"),
    };
    text.lines()
        .find_map(|line| {
            line.strip_prefix("[## visualization ")
                .and_then(|rest| rest.strip_suffix(']'))
        })
        .unwrap_or_else(|| panic!("missing visualization marker in: {text:?}"))
        .to_owned()
}

#[tokio::test]
async fn saves_real_html_fragment_and_full_document_even_through_code_mode_and_overflow() {
    let (_tmp, ctx) = setup();
    let direct = run(
        &ctx,
        json!({"html": WIDGET_HTML, "title": "Click counter", "height": 280}),
    )
    .await
    .unwrap();
    let id = extract_id(&direct);
    let rel = cowork_protocol::visualization_html_path(&id).unwrap();
    let bytes = fs::read(ctx.working_directory.join(&rel)).unwrap();
    assert_eq!(hex::encode(Sha256::digest(&bytes)), id);
    assert!(has_html_kind_marker(&bytes));
    let parsed = HtmlDocument::from_bytes(&id, &bytes).unwrap();
    assert_eq!(parsed.title, "Click counter");
    assert_eq!(parsed.initial_height, 280);
    assert!(parsed.explicit_height);
    assert!(parsed.html.contains(WIDGET_HTML));
    assert!(direct.as_text().unwrap().contains("Click counter"));

    let catalog = DeferredToolCatalog::new(create_builtin_tools(&ctx));
    let mode = CodeModeTool::new(catalog, None);
    let code = format!(
        "return await tools.visualize({});",
        json!({ "html": FULL_DOC_HTML, "title": null })
    );
    let nested = mode
        .execute(Map::from_iter([("code".into(), Value::String(code))]), &ctx)
        .await
        .unwrap();
    let full_id = extract_id(&nested);
    let full_bytes = fs::read(
        ctx.working_directory
            .join(cowork_protocol::visualization_html_path(&full_id).unwrap()),
    )
    .unwrap();
    let full_parsed = HtmlDocument::from_bytes(&full_id, &full_bytes).unwrap();
    assert_eq!(full_parsed.title, "Orbital Sim");
    assert!(full_parsed.html.contains("<canvas id=\"c\""));

    let kept = maybe_spill_tool_output_with_inner(
        "toolCall",
        Some("visualize"),
        "call",
        direct,
        &ctx,
        Some(1),
    )
    .unwrap();
    assert_eq!(extract_id(&kept), id);
}

#[tokio::test]
async fn text_only_models_get_a_usable_reference_without_inline_media() {
    let (_tmp, mut ctx) = setup();
    ctx.provider = ProviderName::Bedrock;
    ctx.model = "some.text-only-model-v1:0".into();
    let ToolOutput::Text(text) = run(&ctx, json!({"html": WIDGET_HTML})).await.unwrap() else {
        panic!("unexpected media for HTML visualization");
    };
    let id = text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("[## visualization ")
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    let bytes = fs::read(
        ctx.working_directory
            .join(cowork_protocol::visualization_html_path(id).unwrap()),
    )
    .unwrap();
    assert_eq!(hex::encode(Sha256::digest(bytes)), id);
}

#[tokio::test]
async fn existing_mismatched_content_is_never_replaced() {
    let (_tmp, ctx) = setup();
    let id = extract_id(&run(&ctx, json!({"html": WIDGET_HTML})).await.unwrap());
    let path = ctx
        .working_directory
        .join(cowork_protocol::visualization_html_path(&id).unwrap());
    fs::write(&path, b"someone else's file").unwrap();
    assert!(run(&ctx, json!({"html": WIDGET_HTML})).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"someone else's file");
}

#[cfg(unix)]
#[tokio::test]
async fn links_are_not_reused_even_when_the_bytes_match() {
    use std::os::unix::fs::symlink;
    let (tmp, ctx) = setup();
    let id = extract_id(&run(&ctx, json!({"html": WIDGET_HTML})).await.unwrap());
    let relative = cowork_protocol::visualization_html_path(&id).unwrap();
    let path = ctx.working_directory.join(&relative);
    let bytes = fs::read(&path).unwrap();
    let external = tmp.path().join("external.html");
    fs::rename(&path, &external).unwrap();
    fs::hard_link(&external, &path).unwrap();
    assert!(run(&ctx, json!({"html": WIDGET_HTML})).await.is_err());
    fs::remove_file(&path).unwrap();
    symlink(&external, &path).unwrap();
    assert!(run(&ctx, json!({"html": WIDGET_HTML})).await.is_err());
    fs::remove_file(&path).unwrap();
    let dir = path.parent().unwrap();
    fs::remove_dir(dir).unwrap();
    symlink(tmp.path(), dir).unwrap();
    assert!(run(&ctx, json!({"html": WIDGET_HTML})).await.is_err());
    assert!(!tmp.path().join(path.file_name().unwrap()).exists());
    assert_eq!(fs::read(external).unwrap(), bytes);
}

struct FileApproval<F>(F);
#[async_trait]
impl<F: Fn() -> bool + Send + Sync> ApprovalHandler for FileApproval<F> {
    async fn approve_command(&self, _: ApprovalDecisionRequest) -> Result<bool, String> {
        unreachable!()
    }
    async fn ask_user(&self, _: &str, _: Option<Vec<String>>) -> Result<String, String> {
        unreachable!()
    }
    async fn approve_file_change(&self, _: &Path, _: Option<&str>) -> Result<bool, String> {
        Ok((self.0)())
    }
}

#[cfg(unix)]
#[tokio::test]
async fn approval_cannot_be_replayed_against_a_swapped_workspace() {
    let (tmp, mut ctx) = setup();
    let moved = tmp.path().join("old-workspace");
    let ws = ctx.working_directory.clone();
    let original = moved.clone();
    ctx.approval_handler = Some(Arc::new(FileApproval(move || {
        fs::rename(&ws, &original).unwrap();
        fs::create_dir(&ws).unwrap();
        true
    })));
    assert!(matches!(
        run(&ctx, json!({"html": WIDGET_HTML})).await,
        Err(ToolError::PathDenied(_))
    ));
    assert!(!ctx.working_directory.join("visualizations").exists());
    assert!(!moved.join("visualizations").exists());
}

#[tokio::test]
async fn unpublished_when_approval_scope_or_mutation_gate_denies() {
    let (_tmp, mut ctx) = setup();
    ctx.approval_handler = Some(Arc::new(FileApproval(|| false)));
    assert!(
        run(&ctx, json!({"html": WIDGET_HTML}))
            .await
            .unwrap_err()
            .to_string()
            .contains("not approved")
    );
    ctx.approval_handler = None;
    ctx.target_paths = Some(vec![ctx.working_directory.join("elsewhere")]);
    assert!(matches!(
        run(&ctx, json!({"html": WIDGET_HTML})).await,
        Err(ToolError::PathDenied(_))
    ));
    ctx.target_paths = None;
    ctx.before_tool_invocation = Some(Arc::new(|_| Err("task locked".into())));
    assert!(
        run(&ctx, json!({"html": WIDGET_HTML}))
            .await
            .unwrap_err()
            .to_string()
            .contains("task locked")
    );
    assert!(!ctx.working_directory.join("visualizations").exists());
    ctx.read_only_role = true;
    assert!(!create_builtin_tools(&ctx).contains_key("visualize"));
    ctx.read_only_role = false;
    ctx.allowed_builtin_tools = Some(["write".to_string()].into_iter().collect());
    assert!(!create_builtin_tools(&ctx).contains_key("visualize"));
}

#[tokio::test]
async fn byte_bounds_removed_javascript_mode_and_invalid_arguments_fail_without_writing() {
    let (_tmp, ctx) = setup();
    for args in [
        json!({}),
        json!({"html": "   "}),
        json!({"html": "<div>\0</div>"}),
        json!({"html": "é".repeat(MAX_HTML_BYTES / 2 + 1)}),
        json!({"html": WIDGET_HTML, "title": "é".repeat(MAX_TITLE_BYTES / 2 + 1)}),
        json!({"html": WIDGET_HTML, "height": MIN_HEIGHT - 1}),
        json!({"html": WIDGET_HTML, "height": MAX_HEIGHT + 1}),
        json!({"html": WIDGET_HTML, "path": "other.html"}),
        json!({"javascript": "return '<g/>'"}),
    ] {
        assert!(
            matches!(
                run(&ctx, args.clone()).await,
                Err(ToolError::InvalidArguments(_))
            ),
            "{args}"
        );
    }
    assert!(!ctx.working_directory.join("visualizations").exists());
}

#[tokio::test]
async fn interactive_chart_saves_a_portable_document_and_returns_a_model_preview() {
    let (_tmp, ctx) = setup();
    let mut chart = json!({"kind":"bar","title":"Orders </script><em>","unit":"units","labels":["Monday","Tuesday"],"series":[{"name":"A & B","values":[-10.0,20.0]}],"target":15.0});
    for kind in ["line", "bar"] {
        chart["kind"] = json!(kind);
        let ToolOutput::Content(parts) = run(&ctx, json!({"chart": chart})).await.unwrap() else {
            panic!()
        };
        let [
            ToolResultPart::Text { text },
            ToolResultPart::Media {
                source: MediaSource::Base64 { data, .. },
                ..
            },
        ] = &parts[..]
        else {
            panic!()
        };
        assert!(
            BASE64
                .decode(data.as_bytes())
                .unwrap()
                .starts_with(b"\x89PNG")
        );
        let id = text
            .strip_prefix("[## visualization ")
            .unwrap()
            .strip_suffix(']')
            .unwrap();
        let doc = fs::read(
            ctx.working_directory
                .join(cowork_protocol::chart::path(id).unwrap()),
        )
        .unwrap();
        assert_eq!(hex::encode(Sha256::digest(&doc)), id);
        assert!(!std::str::from_utf8(&doc).unwrap().contains("</script><em>"));
        assert!(!has_html_kind_marker(&doc));
        let parsed = cowork_protocol::chart::Chart::from_document(&doc).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), chart);
    }
    assert!(
        run(&ctx, json!({"chart": chart, "html": WIDGET_HTML}))
            .await
            .is_err()
    );
    chart["series"][0]["values"] = json!([3]);
    assert!(run(&ctx, json!({"chart": chart})).await.is_err());
}
