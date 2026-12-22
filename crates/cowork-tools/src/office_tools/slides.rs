//! `slides_read`, `slides_edit`, `slides_create`, and `slides_render`.

use std::sync::Arc;

use crate::context::BuiltinTool;

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    Vec::new()
}
