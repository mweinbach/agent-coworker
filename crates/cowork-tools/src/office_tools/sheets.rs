//! `sheet_read`, `sheet_edit`, `sheet_create`, and `sheet_render`.

use std::sync::Arc;

use crate::context::BuiltinTool;

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    Vec::new()
}
