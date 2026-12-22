//! `doc_read`, `doc_edit`, `doc_create`, and `doc_render`.

use std::sync::Arc;

use crate::context::BuiltinTool;

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    Vec::new()
}
