//! Render a fixture through the same registered tool and workspace policy as chat.
//! `cargo run -p cowork-tools --example render_visualization -- WORKSPACE MARKUP_FILE`

use cowork_config::ProviderName;
use cowork_tools::{ToolExecutionContext, create_builtin_tools};
use serde_json::{Map, Value};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let (Some(workspace), Some(input), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: render_visualization WORKSPACE MARKUP_FILE".into());
    };
    let workspace = std::fs::canonicalize(workspace)?;
    let scratch = tempfile::tempdir()?;
    let ctx = ToolExecutionContext::new_for_tests(
        scratch.path().to_owned(),
        workspace,
        ProviderName::Openai,
        "gpt-5.4",
    );
    let args = Map::from_iter([(
        "html".to_owned(),
        Value::String(std::fs::read_to_string(input)?),
    )]);
    let result = create_builtin_tools(&ctx)["visualize"]
        .execute(args, &ctx)
        .await?;
    println!(
        "{}",
        result.as_text().ok_or("missing visualization marker")?
    );
    Ok(())
}
