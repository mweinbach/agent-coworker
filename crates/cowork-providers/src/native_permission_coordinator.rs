//! Serialization of native-runtime filesystem permission decisions (Claude SDK `can_use_tool`,
//! Antigravity ACP `session/request_permission`).
//!
//! Native runtimes can keep several tool calls in flight: one approved mutation can still be
//! running when the next permission request arrives. Validating each request against an
//! independent filesystem snapshot would let an approved mutation (`mv parked exposed`) expose a
//! target after a later read (`cat exposed/link`) had already been authorized against the old
//! state. The coordinator therefore admits one filesystem decision at a time and holds later
//! ones until every approved mutating call has reported a terminal event.

use std::collections::HashMap;
use std::sync::Arc;

use cowork_config::sync::Mutex as SyncMutex;
use tokio::sync::{Mutex as TokioMutex, MutexGuard, Notify};
use uuid::Uuid;

/// Canonical Cowork tools whose native execution reads or writes the filesystem.
pub(crate) fn canonical_tool_accesses_filesystem(tool: &str) -> bool {
    matches!(tool, "bash" | "read" | "write" | "edit" | "grep" | "glob")
}

/// Canonical Cowork tools whose native execution can change the filesystem.
pub(crate) fn canonical_tool_mutates_filesystem(tool: &str) -> bool {
    matches!(tool, "bash" | "write" | "edit")
}

/// Bridged Cowork harness tools (`HarnessMcpBridge`) that can mutate the workspace filesystem
/// directly or through nested tools/subagents (`codeMode`, `spawnAgent`, `worktree`, `mcpCall`,
/// `toolCall`, and external `mcp__*` servers).
pub(crate) fn bridged_tool_may_mutate_filesystem(tool: &str) -> bool {
    let trimmed = tool.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("mcp__") {
        return true;
    }
    matches!(
        lower.as_str(),
        "codemode"
            | "code_mode"
            | "spawnagent"
            | "spawn_agent"
            | "worktree"
            | "mcpcall"
            | "mcp_call"
            | "toolcall"
            | "tool_call"
            | "bash"
            | "write"
            | "edit"
    )
}

#[derive(Default)]
pub(crate) struct NativePermissionCoordinator {
    approval_lock: TokioMutex<()>,
    active_mutations: SyncMutex<HashMap<String, usize>>,
    mutation_completed: Notify,
}

/// RAII guard tracking an in-flight bridged mutation inside [`HarnessMcpBridge`].
/// Dropping the guard synchronously removes the mutation and wakes all waiters, even if the
/// request handler is cancelled or panics.
pub(crate) struct BridgedMutationGuard {
    coordinator: Arc<NativePermissionCoordinator>,
    id: String,
}

impl Drop for BridgedMutationGuard {
    fn drop(&mut self) {
        self.coordinator.release_mutation(&self.id);
    }
}

impl NativePermissionCoordinator {
    fn release_mutation(&self, id: &str) {
        let removed = {
            let mut active = self.active_mutations.lock();
            if let Some(count) = active.get_mut(id) {
                if *count > 1 {
                    *count -= 1;
                    false
                } else {
                    active.remove(id);
                    true
                }
            } else {
                false
            }
        };
        if removed {
            self.mutation_completed.notify_waiters();
        }
    }

    /// Serializes a filesystem permission decision: returns once no other decision is running
    /// and every approved native or bridged mutation has completed. Hold the guard until the
    /// decision (and any [`Self::track_mutation`]) is done.
    ///
    /// Registers `notified()` BEFORE dropping the `active_mutations` lock (`enable()`) so a
    /// concurrent `clear()` (`notify_waiters()`) or `complete_tool()` can never cause a lost
    /// wakeup, and releases `approval_lock` while waiting so bridged mutation guards cannot
    /// AB/BA deadlock.
    pub(crate) async fn begin_filesystem_decision(&self) -> MutexGuard<'_, ()> {
        loop {
            let permit = self.approval_lock.lock().await;
            let notified = self.mutation_completed.notified();
            tokio::pin!(notified);
            {
                let active = self.active_mutations.lock();
                if active.is_empty() {
                    return permit;
                }
                notified.as_mut().enable();
            }
            drop(permit);
            notified.await;
        }
    }

    /// Registers an in-flight bridged mutating tool call (`HarnessMcpBridge`) so native
    /// filesystem permission decisions wait until the bridged execution completes, and never
    /// begins mutating while a native filesystem permission decision holds `approval_lock`.
    pub(crate) async fn begin_bridged_mutation(self: &Arc<Self>) -> BridgedMutationGuard {
        let _permit = self.approval_lock.lock().await;
        let id = format!("bridged:{}", Uuid::new_v4());
        *self.active_mutations.lock().entry(id.clone()).or_insert(0) += 1;
        drop(_permit);
        BridgedMutationGuard {
            coordinator: Arc::clone(self),
            id,
        }
    }

    /// Records an approved mutating call until its terminal event. Returns `false` (the caller
    /// must deny the call) when the runtime gave no tool-call id to correlate completion with.
    pub(crate) async fn track_mutation(&self, tool_call_id: Option<&str>) -> bool {
        let Some(id) = tool_call_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return false;
        };
        *self
            .active_mutations
            .lock()
            .entry(id.to_owned())
            .or_insert(0) += 1;
        true
    }

    /// Marks a tool call terminal (completed, failed or cancelled).
    pub(crate) async fn complete_tool(&self, tool_call_id: &str) {
        self.release_mutation(tool_call_id.trim());
    }

    /// Releases every waiter when the runtime stream ends.
    pub(crate) async fn clear(&self) {
        self.active_mutations.lock().clear();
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

    #[tokio::test]
    async fn clear_never_loses_wakeup_for_concurrent_filesystem_decision_waiters() {
        for _ in 0..200 {
            let coordinator = Arc::new(NativePermissionCoordinator::default());
            assert!(coordinator.track_mutation(Some("call-race")).await);
            let c1 = Arc::clone(&coordinator);
            let waiter = tokio::spawn(async move {
                let _permit = c1.begin_filesystem_decision().await;
            });
            let c2 = Arc::clone(&coordinator);
            let clearer = tokio::spawn(async move {
                tokio::task::yield_now().await;
                c2.clear().await;
            });
            tokio::time::timeout(Duration::from_secs(2), async {
                waiter.await.unwrap();
                clearer.await.unwrap();
            })
            .await
            .expect("clear() must never drop wakeup for begin_filesystem_decision()");
        }
    }

    #[tokio::test]
    async fn bridged_mutation_guard_blocks_native_filesystem_decisions_without_deadlock() {
        let coordinator = Arc::new(NativePermissionCoordinator::default());
        // Simulate can_use_tool tracking the bridged call, then native Read queuing, then
        // HarnessMcpBridge acquiring begin_bridged_mutation() concurrently.
        assert!(coordinator.track_mutation(Some("bridged-tu-1")).await);
        let c_read = Arc::clone(&coordinator);
        let read_waiter = tokio::spawn(async move {
            let _permit = c_read.begin_filesystem_decision().await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!read_waiter.is_finished());

        // Must NOT deadlock against the waiting native Read decision.
        let guard = tokio::time::timeout(
            Duration::from_secs(2),
            coordinator.begin_bridged_mutation(),
        )
        .await
        .expect("begin_bridged_mutation must not AB/BA deadlock with waiting filesystem decision");

        // Completing the outer tool_use_id still leaves the active bridged guard blocking Read.
        coordinator.complete_tool("bridged-tu-1").await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !read_waiter.is_finished(),
            "native Read must wait while bridged mutation guard is held"
        );

        // Dropping the bridged guard releases Read.
        drop(guard);
        tokio::time::timeout(Duration::from_secs(2), read_waiter)
            .await
            .expect("dropping BridgedMutationGuard releases waiting filesystem decision")
            .unwrap();
    }

    #[tokio::test]
    async fn duplicate_mutation_ids_are_reference_counted() {
        let coordinator = Arc::new(NativePermissionCoordinator::default());
        assert!(coordinator.track_mutation(Some("dup-1")).await);
        assert!(coordinator.track_mutation(Some("  dup-1  ")).await);

        let waiter = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                let _permit = coordinator.begin_filesystem_decision().await;
            })
        };

        coordinator.complete_tool("dup-1").await;
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !waiter.is_finished(),
            "first completion of duplicate id must keep waiting decision blocked"
        );

        coordinator.complete_tool("dup-1").await;
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("second completion releases waiting decision")
            .unwrap();

        // Extra completion must not panic or underflow.
        coordinator.complete_tool("dup-1").await;
    }
}
