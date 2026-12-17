use super::*;
use crate::catalog::{DeferredToolCatalog, create_builtin_tools};
use crate::code_mode_tool::CodeModeTool;
use crate::context::{ApprovalDecisionRequest, ApprovalHandler};
use crate::overflow::maybe_spill_tool_output_with_inner;
use cowork_config::ProviderName;
use std::fs;
use std::sync::Arc;

const FIGURE: &str = r##"<figure><svg width="72" height="32"><rect width="72" height="32" fill="#ff5500"/></svg></figure>"##;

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
    VisualizeTool
        .execute(args.as_object().unwrap().clone(), ctx)
        .await
}

fn preview(output: &ToolOutput) -> (String, Vec<u8>) {
    let ToolOutput::Content(parts) = output else {
        panic!("missing rich preview")
    };
    let [
        ToolResultPart::Text { text },
        ToolResultPart::Media {
            kind: MediaKind::Image,
            source: MediaSource::Base64 { mime_type, data },
        },
    ] = &parts[..]
    else {
        panic!("missing PNG")
    };
    assert_eq!(mime_type, "image/png");
    let bytes = BASE64.decode(data.as_bytes()).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let id = hex::encode(Sha256::digest(&bytes));
    assert!(
        text.lines()
            .any(|s| s == format!("[## visualization {id}]"))
    );
    (cowork_protocol::visualization_path(&id).unwrap(), bytes)
}

#[tokio::test]
async fn preview_is_the_saved_png_even_through_code_mode_and_overflow() {
    let (_tmp, ctx) = setup();
    let direct = run(&ctx, json!({"html": FIGURE, "title": "Lead time"}))
        .await
        .unwrap();
    let (path, bytes) = preview(&direct);
    assert_eq!(fs::read(ctx.working_directory.join(&path)).unwrap(), bytes);
    assert!(direct.as_text().unwrap().contains("Lead time"));

    let mut base = create_builtin_tools(&ctx);
    base.insert("visualize".to_owned(), Arc::new(VisualizeTool));
    let catalog = DeferredToolCatalog::new(base);
    let mode = CodeModeTool::new(catalog, None);
    let code = format!(
        "return await tools.visualize({});",
        json!({ "html": FIGURE, "title": null })
    );
    let nested = mode
        .execute(Map::from_iter([("code".into(), Value::String(code))]), &ctx)
        .await
        .unwrap();
    assert_eq!(preview(&nested), (path.clone(), bytes.clone()));
    let kept = maybe_spill_tool_output_with_inner(
        "toolCall",
        Some("visualize"),
        "call",
        direct,
        &ctx,
        Some(1),
    )
    .unwrap();
    assert_eq!(preview(&kept), (path, bytes));
}

#[tokio::test]
async fn text_only_models_get_a_usable_reference_without_inline_media() {
    let (_tmp, mut ctx) = setup();
    ctx.provider = ProviderName::Bedrock;
    ctx.model = "some.text-only-model-v1:0".into();
    let ToolOutput::Text(text) = run(&ctx, json!({"html":FIGURE})).await.unwrap() else {
        panic!("unexpected media for text-only model");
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
            .join(cowork_protocol::visualization_path(id).unwrap()),
    )
    .unwrap();
    assert_eq!(hex::encode(Sha256::digest(bytes)), id);
}

#[tokio::test]
async fn existing_mismatched_content_is_never_replaced() {
    let (_tmp, ctx) = setup();
    let (relative, _) = preview(&run(&ctx, json!({"html":FIGURE})).await.unwrap());
    let path = ctx.working_directory.join(relative);
    fs::write(&path, b"someone else's file").unwrap();
    assert!(run(&ctx, json!({"html":FIGURE})).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"someone else's file");
}

#[cfg(unix)]
#[tokio::test]
async fn links_are_not_reused_even_when_the_bytes_match() {
    use std::os::unix::fs::symlink;
    let (tmp, ctx) = setup();
    let (relative, bytes) = preview(&run(&ctx, json!({"html":FIGURE})).await.unwrap());
    let path = ctx.working_directory.join(&relative);
    let external = tmp.path().join("external.png");
    fs::rename(&path, &external).unwrap();
    fs::hard_link(&external, &path).unwrap();
    assert!(run(&ctx, json!({"html":FIGURE})).await.is_err());
    fs::remove_file(&path).unwrap();
    symlink(&external, &path).unwrap();
    assert!(run(&ctx, json!({"html":FIGURE})).await.is_err());
    fs::remove_file(&path).unwrap();
    let dir = path.parent().unwrap();
    fs::remove_dir(dir).unwrap();
    symlink(tmp.path(), dir).unwrap();
    assert!(run(&ctx, json!({"html":FIGURE})).await.is_err());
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
        run(&ctx, json!({"html":FIGURE})).await,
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
        run(&ctx, json!({"html":FIGURE}))
            .await
            .unwrap_err()
            .to_string()
            .contains("not approved")
    );
    ctx.approval_handler = None;
    ctx.target_paths = Some(vec![ctx.working_directory.join("elsewhere")]);
    assert!(matches!(
        run(&ctx, json!({"html":FIGURE})).await,
        Err(ToolError::PathDenied(_))
    ));
    ctx.target_paths = None;
    ctx.before_tool_invocation = Some(Arc::new(|_| Err("task locked".into())));
    assert!(
        run(&ctx, json!({"html":FIGURE}))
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
async fn byte_bounds_and_unknown_path_arguments_fail_without_writing() {
    let (_tmp, ctx) = setup();
    for args in [
        json!({"html":"é".repeat(MAX_HTML_BYTES / 2 + 1)}),
        json!({"html":FIGURE,"title":"é".repeat(MAX_TITLE_BYTES / 2 + 1)}),
        json!({"html":FIGURE,"path":"other.png"}),
    ] {
        assert!(matches!(
            run(&ctx, args).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    assert!(!ctx.working_directory.join("visualizations").exists());
}

#[tokio::test]
async fn interactive_chart_saves_a_portable_document_and_returns_a_model_preview() {
    let (_tmp, ctx) = setup();
    let mut chart = json!({"kind":"bar","title":"Orders </script><em>","unit":"units","labels":["Monday","Tuesday"],"series":[{"name":"A & B","values":[-10.0,20.0]}],"target":15.0});
    for kind in ["line", "bar"] {
        chart["kind"] = json!(kind);
        let ToolOutput::Content(parts) = run(&ctx, json!({"chart":chart})).await.unwrap() else {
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
        let parsed = cowork_protocol::chart::Chart::from_document(&doc).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), chart);
    }
    assert!(
        run(&ctx, json!({"chart":chart,"html":FIGURE}))
            .await
            .is_err()
    );
    chart["series"][0]["values"] = json!([3]);
    assert!(run(&ctx, json!({"chart":chart})).await.is_err());
}

#[tokio::test]
async fn javascript_preview_and_reopened_interaction_use_the_same_renderer() {
    let (_tmp, ctx) = setup();
    let source = r#"if(event.type==='click') state.x=event.x; return {svg:'<circle cx="'+(state.x??360)+'" cy="180" r="40" fill="teal"/>',caption:'Click to move'};"#;
    let input = json!({"javascript":source,"title":"Move the dot"});
    let ToolOutput::Content(parts) = run(&ctx, input).await.unwrap() else {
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
    let id = text
        .lines()
        .last()
        .unwrap()
        .strip_prefix("[## visualization ")
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    let bytes = fs::read(ctx.working_directory.join(Script::path(id).unwrap())).unwrap();
    assert_eq!(id, hex::encode(Sha256::digest(&bytes)));
    let saved: Script = serde_json::from_slice(&bytes).unwrap();
    let init = saved.frame(&json!({}), Event::Init, false).unwrap();
    let preview = BASE64.decode(data.as_bytes()).unwrap();
    assert_eq!(init.png().unwrap(), preview);
    let moved = saved
        .frame(&init.state, Event::Click { x: 90., y: 24. }, false)
        .unwrap();
    assert_ne!(moved.png().unwrap(), preview);
    assert_eq!(moved.state["x"], 90.);
    for args in [
        json!({"javascript":source,"html":FIGURE}),
        json!({"javascript":"return 3"}),
        json!({"javascript":"while(true){}"}),
    ] {
        assert!(run(&ctx, args).await.is_err());
    }
    assert_eq!(
        fs::read_dir(ctx.working_directory.join("visualizations"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn html_wrapped_svg_with_drop_shadow_filter_renders_and_schema_documents_limits() {
    let (_tmp, ctx) = setup();
    let wrapped = r##"<!DOCTYPE html>
    <html>
    <head>
      <meta charset="utf-8">
      <title>Diagram</title>
      <style>
        body { margin: 0; }
        .card { fill: #2563eb; filter: url(#shadow); }
      </style>
    </head>
    <body>
      <svg width="100" height="80" viewBox="0 0 100 80">
        <defs>
          <filter id="shadow" x="-20%" y="-20%" width="150%" height="150%">
            <feDropShadow dx="4" dy="4" stdDeviation="2" flood-color="#000" flood-opacity="0.4"/>
          </filter>
        </defs>
        <rect width="100" height="80" fill="#fff"/>
        <rect class="card" x="20" y="20" width="40" height="30" rx="6"/>
      </svg>
    </body>
    </html>"##;
    let output = run(&ctx, json!({"html": wrapped, "title": "Shadow diagram"}))
        .await
        .unwrap();
    let (_path, bytes) = preview(&output);
    assert!(bytes.starts_with(b"\x89PNG"));

    let err = run(
        &ctx,
        json!({"html": "<!DOCTYPE html><html><body><div>Not an SVG</div></body></html>"}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("<svg>"), "{err}");

    let schema = VisualizeTool.input_schema();
    let html_desc = schema["properties"]["html"]["description"]
        .as_str()
        .unwrap();
    assert!(html_desc.contains("not <!DOCTYPE html>"), "{html_desc}");
    assert!(html_desc.contains("<feDropShadow>"), "{html_desc}");
    assert!(html_desc.contains("Unsupported:"), "{html_desc}");
    assert!(
        VisualizeTool
            .description()
            .contains("call visualize directly"),
        "{}",
        VisualizeTool.description()
    );
}

#[tokio::test]
async fn quick_chat_allows_visualize_artifacts_but_keeps_cowork_home_protected() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let cowork_home = home.join(".cowork");
    let one_off_ws = cowork_home.join("chats").join("oneoff-test-chat");
    let sibling_ws = cowork_home.join("chats").join("oneoff-other-chat");
    let auth_dir = cowork_home.join("auth");
    fs::create_dir_all(&one_off_ws).unwrap();
    fs::create_dir_all(&sibling_ws).unwrap();
    fs::create_dir_all(&auth_dir).unwrap();

    let ctx = ToolExecutionContext::new_for_tests(
        fs::canonicalize(&home).unwrap(),
        fs::canonicalize(&one_off_ws).unwrap(),
        ProviderName::Openai,
        "gpt-5.4",
    );

    // Interactive chart and SVG visualizations succeed in the Quick chat's own workspace.
    let chart_out = run(
        &ctx,
        json!({
            "chart": {
                "kind": "bar",
                "title": "Scores",
                "labels": ["A", "B"],
                "series": [{ "name": "Run 1", "values": [10, 20] }]
            }
        }),
    )
    .await
    .expect("visualize chart must succeed in Quick chat");
    assert!(chart_out.as_text().unwrap().contains("[## visualization "));

    let svg_out = run(&ctx, json!({ "html": FIGURE }))
        .await
        .expect("visualize svg must succeed in Quick chat");
    let (rel, bytes) = preview(&svg_out);
    assert_eq!(fs::read(ctx.working_directory.join(&rel)).unwrap(), bytes);

    // General write guard still blocks cowork_home, including this chat's visualizations/ dir.
    assert!(
        crate::context::assert_write_path_allowed(&one_off_ws.join(&rel), &ctx).is_err(),
        "general writes under cowork_home must remain blocked"
    );
    assert!(
        assert_visualization_write_path_allowed(&one_off_ws.join("notes.txt"), &ctx).is_err(),
        "visualize guard must not allow non-visualization paths in Quick chat"
    );
    assert!(
        assert_visualization_write_path_allowed(
            &sibling_ws.join("visualizations").join("x.html"),
            &ctx
        )
        .is_err(),
        "visualize guard must not allow sibling chat visualization dirs"
    );
    assert!(
        assert_visualization_write_path_allowed(
            &auth_dir.join("visualizations").join("x.html"),
            &ctx
        )
        .is_err(),
        "visualize guard must not allow auth/ paths"
    );
}
