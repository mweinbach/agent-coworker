//! Serialization of native-runtime filesystem permission decisions (Claude SDK `can_use_tool`,
//! Antigravity ACP `session/request_permission`).
//!
//! Native runtimes can keep several tool calls in flight: one approved mutation can still be
//! running when the next permission request arrives. Validating each request against an
//! independent filesystem snapshot would let an approved mutation (`mv parked exposed`) expose a
//! target after a later read (`cat exposed/link`) had already been authorized against the old
//! state. The coordinator therefore admits one filesystem decision at a time and holds later
//! ones until every approved mutating call has reported a terminal event.

use std::collections::HashSet;

use tokio::sync::{Mutex as TokioMutex, MutexGuard, Notify};

/// Canonical Cowork tools whose native execution reads or writes the filesystem.
pub(crate) fn canonical_tool_accesses_filesystem(tool: &str) -> bool {
    matches!(tool, "bash" | "read" | "write" | "edit" | "grep" | "glob")
}

/// Canonical Cowork tools whose native execution can change the filesystem.
pub(crate) fn canonical_tool_mutates_filesystem(tool: &str) -> bool {
    matches!(tool, "bash" | "write" | "edit")
}

#[derive(Default)]
pub(crate) struct NativePermissionCoordinator {
    approval_lock: TokioMutex<()>,
    active_mutations: TokioMutex<HashSet<String>>,
    mutation_completed: Notify,
}

impl NativePermissionCoordinator {
    /// Serializes a filesystem permission decision: returns once no other decision is running
    /// and every approved mutation has completed. Hold the guard until the decision (and any
    /// [`Self::track_mutation`]) is done.
    pub(crate) async fn begin_filesystem_decision(&self) -> MutexGuard<'_, ()> {
        let permit = self.approval_lock.lock().await;
        self.wait_for_mutations().await;
        permit
    }

    async fn wait_for_mutations(&self) {
        loop {
            if self.active_mutations.lock().await.is_empty() {
                return;
            }
            self.mutation_completed.notified().await;
        }
    }

    /// Records an approved mutating call until its terminal event. Returns `false` (the caller
    /// must deny the call) when the runtime gave no tool-call id to correlate completion with.
    pub(crate) async fn track_mutation(&self, tool_call_id: Option<&str>) -> bool {
        let Some(id) = tool_call_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return false;
        };
        self.active_mutations.lock().await.insert(id.to_owned());
        true
    }

    /// Marks a tool call terminal (completed, failed or cancelled).
    pub(crate) async fn complete_tool(&self, tool_call_id: &str) {
        if self
            .active_mutations
            .lock()
            .await
            .remove(tool_call_id.trim())
        {
            self.mutation_completed.notify_one();
        }
    }

    /// Releases every waiter when the runtime stream ends.
    pub(crate) async fn clear(&self) {
        self.active_mutations.lock().await.clear();
        self.mutation_completed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_filesystem_decision_waits_for_the_approved_mutation_to_complete() {
        let coordinator = Arc::new(NativePermissionCoordinator::default());
        {
            let _permit = coordinator.begin_filesystem_decision().await;
            assert!(coordinator.track_mutation(Some("call-1")).await);
        }
        let waiter = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                let _permit = coordinator.begin_filesystem_decision().await;
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "must wait for call-1 to complete");
        coordinator.complete_tool("call-1").await;
        tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("released once call-1 completes")
            .unwrap();
    }

    #[tokio::test]
    async fn a_mutation_without_a_call_id_cannot_be_tracked() {
        let coordinator = NativePermissionCoordinator::default();
        assert!(!coordinator.track_mutation(None).await);
        assert!(!coordinator.track_mutation(Some("  ")).await);
    }
}
