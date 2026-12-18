//! A single turn-owned slot, never a process-wide job registry. While a cell is outstanding
//! the runner routes every call here so another mutation cannot race the program.
use std::sync::Arc;
use std::time::Duration;

use cowork_inference::ToolDefinition;
use cowork_js_vm::code_mode::MAX_CODE_MODE_WALL_MS;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::catalog::{ToolBatchCall, ensure_not_cancelled};
use crate::code_mode_tool::{CodeModeTool, code_mode_tool_output};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolOutput, ToolResult,
    normalize_and_validate_args,
};

// Leave room for model and network latency before a five-minute prefix cache expires.
const MAX_YIELD_MS: u64 = 240_000;

struct Cell {
    id: String,
    cancel: CancellationToken,
    task: JoinHandle<ToolResult<ToolOutput>>,
}

impl Drop for Cell {
    fn drop(&mut self) {
        // Let the VM unwind and join its nested calls rather than aborting the supervisor.
        self.cancel.cancel();
    }
}

pub struct CodeModeCells {
    tool: Arc<CodeModeTool>,
    pending: Option<Cell>,
}

impl CodeModeCells {
    pub fn new(tool: Arc<CodeModeTool>) -> Self {
        Self {
            tool,
            pending: None,
        }
    }

    fn start_schema(&self) -> Value {
        let mut schema = self.tool.input_schema();
        schema["properties"]["yieldMs"] = json!({
            "type": "integer", "minimum": 0, "maximum": MAX_YIELD_MS,
            "description": "For long I/O only: opt into a 10-minute cell and wait this long before yielding. If status is running, call codeModeWait with cellId before any other tool. Omit for a normal 30s run."
        });
        schema
    }

    fn wait_definition() -> ToolDefinition {
        ToolDefinition {
            name: "codeModeWait".to_owned(),
            description: "Collect a running codeMode cell without replaying it. Waits up to 240s by default. Repeat only if still running. Terminate cancels and discards the result, not prior side effects.".to_owned(),
            parameters: json!({
                "type": "object", "additionalProperties": false,
                "properties": {
                    "cellId": { "type": "string", "minLength": 1 },
                    "yieldMs": { "type": "integer", "minimum": 1, "maximum": MAX_YIELD_MS },
                    "terminate": { "type": "boolean" }
                },
                "required": ["cellId"]
            }),
        }
    }

    pub fn extend_definitions(&self, defs: &mut Vec<ToolDefinition>) {
        if let Some(index) = defs.iter().position(|d| d.name == "codeMode") {
            defs[index].parameters = self.start_schema();
            defs.insert(index + 1, Self::wait_definition());
        }
    }

    pub fn handles(&self, call: &ToolBatchCall) -> bool {
        self.pending.is_some()
            || call.tool_name == "codeModeWait"
            || (call.tool_name == "codeMode"
                && call.arguments.get("yieldMs").is_some_and(|v| !v.is_null()))
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub async fn cancel_pending(&mut self) {
        if let Some(mut cell) = self.pending.take() {
            cell.cancel.cancel();
            let _ = (&mut cell.task).await;
        }
    }

    pub async fn dispatch(
        &mut self,
        call: &ToolBatchCall,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        ensure_not_cancelled(ctx)?;
        let args = if call.tool_name == "codeModeWait" {
            let args =
                normalize_and_validate_args(&Self::wait_definition().parameters, &call.arguments)?;
            let Some(cell) = &self.pending else {
                return Err(ToolError::InvalidArguments(
                    "No running cell in this turn".into(),
                ));
            };
            if args["cellId"] != cell.id {
                return Err(ToolError::InvalidArguments(
                    "Unknown codeMode cellId".into(),
                ));
            }
            ctx.check_before_tool_invocation("codeModeWait")?;
            if args.get("terminate") == Some(&Value::Bool(true)) {
                self.cancel_pending().await;
                return Ok(ToolOutput::Json(
                    json!({"status":"cancelled", "cellId":args["cellId"]}),
                ));
            }
            args
        } else if let Some(cell) = &self.pending {
            return Err(ToolError::Execution(format!(
                "Collect cell {} with codeModeWait first",
                cell.id
            )));
        } else if call.tool_name == "codeMode" {
            let args = normalize_and_validate_args(&self.start_schema(), &call.arguments)?;
            let code = args["code"].as_str().unwrap().to_owned();
            ctx.check_before_tool_invocation("codeMode")?;
            let ctx = ctx.clone();
            let tool = self.tool.clone();
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let task = tokio::spawn(async move {
                let mut limits = tool.limits.clone();
                limits.timeout_ms = MAX_CODE_MODE_WALL_MS;
                let result = tool.run(&code, &ctx, limits, token).await?;
                Ok(code_mode_tool_output(result.value, &ctx))
            });
            self.pending = Some(Cell {
                id: Uuid::new_v4().to_string(),
                cancel,
                task,
            });
            args
        } else {
            return Err(ToolError::InvalidArguments(
                "Expected codeMode or codeModeWait".into(),
            ));
        };
        let ms = args
            .get("yieldMs")
            .and_then(Value::as_u64)
            .unwrap_or(MAX_YIELD_MS);
        let cell = self.pending.as_mut().unwrap();
        if ms != 0
            && let Ok(done) = tokio::time::timeout(Duration::from_millis(ms), &mut cell.task).await
        {
            self.pending = None;
            return done.map_err(|e| ToolError::Execution(format!("codeMode cell failed: {e}")))?;
        }
        Ok(ToolOutput::Json(
            json!({"status":"running", "cellId":cell.id}),
        ))
    }
}
