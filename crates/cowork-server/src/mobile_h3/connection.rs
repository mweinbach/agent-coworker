use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use cowork_config::sync::{Mutex, RwLock};
use cowork_protocol::{
    JsonRpcLiteClientMessage, JsonRpcLiteId, JsonRpcLiteOutbound, WEBSOCKET_SUBPROTOCOL,
};
use futures_util::Stream;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::jsonrpc::{ConnectionRpcState, dispatch_client_message};
use crate::registry::{ConnectionAccessFlags, ServerRuntimeState, map_remove_if};
use crate::workspace_file_monitor::WORKSPACE_FILE_CHANGED_METHOD;

pub const HTTP_RPC_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

// Each event stream must remain bounded independently of the shared send queue.
// A stalled stream closes on overflow, letting the client reconnect and resume.
const MAX_PENDING_SSE_FRAMES: usize = 256;
type EventSinks = Arc<Mutex<HashMap<u64, mpsc::Sender<Bytes>>>>;

pub struct H3DeviceConnection {
    pub conn_state: Arc<ConnectionRpcState>,
    runtime: Arc<ServerRuntimeState>,
    keepalive_interval: Duration,
    closed: AtomicBool,
    cancel: CancellationToken,
    in_flight: Mutex<HashMap<JsonRpcLiteId, u64>>,
    next_waiter_token: AtomicU64,
    next_sink_id: AtomicU64,
    sinks: EventSinks,
    keepalive_task: Mutex<Option<JoinHandle<()>>>,
    forwarder_task: JoinHandle<()>,
}

impl H3DeviceConnection {
    pub fn new(runtime: Arc<ServerRuntimeState>, keepalive_interval: Duration) -> Arc<Self> {
        let connection_id = Uuid::new_v4().to_string();
        let conn_state = Arc::new(ConnectionRpcState::new_with_protocol_mode(
            connection_id.clone(),
            "h3",
            "h3",
            Some(WEBSOCKET_SUBPROTOCOL.to_owned()),
        ));
        conn_state.set_task_permissions(false, false);
        runtime.set_connection_access(
            &connection_id,
            ConnectionAccessFlags {
                workspace_control_events_allowed: false,
                task_read_allowed: false,
                task_mutation_allowed: false,
            },
        );

        let (tx, mut rx) = mpsc::channel::<String>(256);
        let cancel = runtime.register_ws_sink(&connection_id, tx);
        let forwarder_cancel = cancel.clone();

        let sinks: EventSinks = Arc::new(Mutex::new(HashMap::new()));
        let sinks_for_fwd = Arc::clone(&sinks);
        let rt_for_fwd = Arc::clone(&runtime);
        let cid_for_fwd = connection_id.clone();
        let state_for_fwd = Arc::clone(&conn_state);

        let forwarder_task = tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    _ = forwarder_cancel.cancelled() => break,
                    Some(frame) = rx.recv() => frame,
                    else => break,
                };
                // Recheck grants at delivery time for deferred file-change notifications.
                let withheld = is_workspace_file_changed_frame(&frame)
                    && !(state_for_fwd.is_ready()
                        && rt_for_fwd.is_workspace_control_events_allowed(&cid_for_fwd));
                if !withheld {
                    let sse_chunk = Bytes::from(format!("data: {frame}\n\n"));
                    let mut guard = sinks_for_fwd.lock();
                    guard.retain(|_, sink_tx| sink_tx.try_send(sse_chunk.clone()).is_ok());
                }
                rt_for_fwd.flush_connection_queue(&cid_for_fwd);
            }
            sinks_for_fwd.lock().clear();
        });

        Arc::new(Self {
            conn_state,
            runtime,
            keepalive_interval,
            closed: AtomicBool::new(false),
            cancel,
            in_flight: Mutex::new(HashMap::new()),
            next_waiter_token: AtomicU64::new(1),
            next_sink_id: AtomicU64::new(1),
            sinks,
            keepalive_task: Mutex::new(None),
            forwarder_task,
        })
    }

    fn send_sse_frame(&self, json_frame: &str) {
        let chunk = Bytes::from(format!("data: {json_frame}\n\n"));
        let mut guard = self.sinks.lock();
        guard.retain(|_, tx| tx.try_send(chunk.clone()).is_ok());
        if guard.is_empty()
            && let Some(t) = self.keepalive_task.lock().take()
        {
            t.abort();
        }
    }

    fn sync_keepalive(self: &Arc<Self>) {
        if self.sinks.lock().is_empty() {
            if let Some(t) = self.keepalive_task.lock().take() {
                t.abort();
            }
            return;
        }
        let mut kt = self.keepalive_task.lock();
        if kt.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let interval_dur = self.keepalive_interval;
        let sinks_ref = Arc::clone(&self.sinks);
        let cancel = self.cancel.clone();
        *kt = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let chunk = Bytes::from_static(b": keepalive\n\n");
                        let mut guard = sinks_ref.lock();
                        guard.retain(|_, tx| tx.try_send(chunk.clone()).is_ok());
                        if guard.is_empty() {
                            break;
                        }
                    }
                }
            }
        }));
    }

    pub fn add_event_sink(self: &Arc<Self>) -> (u64, mpsc::Receiver<Bytes>) {
        let sink_id = self.next_sink_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(MAX_PENDING_SSE_FRAMES);
        let _ = tx.try_send(Bytes::from_static(b": cowork events\n\n"));
        self.sinks.lock().insert(sink_id, tx);
        self.sync_keepalive();
        (sink_id, rx)
    }

    pub fn remove_event_sink(self: &Arc<Self>, sink_id: u64) {
        self.sinks.lock().remove(&sink_id);
        self.sync_keepalive();
    }

    pub async fn dispatch(
        self: &Arc<Self>,
        message: JsonRpcLiteClientMessage,
    ) -> Result<Option<Value>, String> {
        if self.cancel.is_cancelled() || self.closed.load(Ordering::Acquire) {
            return Err("HTTP JSON-RPC connection closed.".to_owned());
        }

        match message {
            JsonRpcLiteClientMessage::Notification(_)
            | JsonRpcLiteClientMessage::ClientResponse(_) => {
                if let Some(resp) =
                    dispatch_client_message(&self.runtime, &self.conn_state, message).await
                    && let Ok(serialized) = serde_json::to_string(&resp)
                {
                    self.send_sse_frame(&serialized);
                }
                for notif in self.conn_state.drain_deferred_broadcasts() {
                    self.runtime
                        .broadcast_to_all(&JsonRpcLiteOutbound::Notification(notif));
                }
                Ok(None)
            }
            JsonRpcLiteClientMessage::Request(req) => {
                let req_id = req.id.clone();
                let waiter_token = self.next_waiter_token.fetch_add(1, Ordering::Relaxed);
                {
                    let mut in_flight = self.in_flight.lock();
                    if in_flight.contains_key(&req_id) {
                        return Err(
                            "A JSON-RPC request with this id is already pending.".to_owned()
                        );
                    }
                    in_flight.insert(req_id.clone(), waiter_token);
                }

                struct InFlightGuard<'a> {
                    conn: &'a H3DeviceConnection,
                    id: JsonRpcLiteId,
                    token: u64,
                }
                impl Drop for InFlightGuard<'_> {
                    fn drop(&mut self) {
                        let mut guard = self.conn.in_flight.lock();
                        if guard.get(&self.id) == Some(&self.token) {
                            guard.remove(&self.id);
                        }
                    }
                }
                let _in_flight_guard = InFlightGuard {
                    conn: self.as_ref(),
                    id: req_id,
                    token: waiter_token,
                };

                let dispatch_fut = async {
                    let resp = dispatch_client_message(
                        &self.runtime,
                        &self.conn_state,
                        JsonRpcLiteClientMessage::Request(req),
                    )
                    .await;
                    for notif in self.conn_state.drain_deferred_broadcasts() {
                        self.runtime
                            .broadcast_to_all(&JsonRpcLiteOutbound::Notification(notif));
                    }
                    resp
                };

                let maybe_resp = tokio::select! {
                    _ = self.cancel.cancelled() => {
                        return Err("HTTP JSON-RPC connection closed.".to_owned());
                    }
                    _ = tokio::time::sleep(HTTP_RPC_RESPONSE_TIMEOUT) => {
                        return Err("Timed out waiting for JSON-RPC response.".to_owned());
                    }
                    res = dispatch_fut => res,
                };

                let val = maybe_resp
                    .and_then(|r| serde_json::to_value(r).ok())
                    .unwrap_or_else(|| json!({}));
                Ok(Some(val))
            }
        }
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cancel.cancel();
        if let Some(t) = self.keepalive_task.lock().take() {
            t.abort();
        }
        self.sinks.lock().clear();
        self.in_flight.lock().clear();
        self.forwarder_task.abort();
        self.runtime
            .remove_connection(&self.conn_state.connection_id);
    }
}

/// Whether a serialized outbound frame is a `cowork/workspace/fileChanged` notification.
fn is_workspace_file_changed_frame(frame: &str) -> bool {
    frame.contains(WORKSPACE_FILE_CHANGED_METHOD)
        && serde_json::from_str::<Value>(frame).is_ok_and(|value| {
            value.get("method").and_then(Value::as_str) == Some(WORKSPACE_FILE_CHANGED_METHOD)
        })
}

pub struct H3DeviceConnections {
    runtime: Arc<ServerRuntimeState>,
    keepalive_interval: Duration,
    connections: RwLock<HashMap<String, Arc<H3DeviceConnection>>>,
    /// The SSE stream that currently owns each device's connection. Every owner change and the
    /// owner-conditional teardown in [`Self::release_sse_stream`] run under this lock, so a stale
    /// stream can never read "still owner" and then tear down a replacement installed meanwhile.
    stream_owners: Mutex<HashMap<String, u64>>,
    next_owner_id: AtomicU64,
}

impl H3DeviceConnections {
    pub fn new(runtime: Arc<ServerRuntimeState>, keepalive_interval: Duration) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            keepalive_interval,
            connections: RwLock::new(HashMap::new()),
            stream_owners: Mutex::new(HashMap::new()),
            next_owner_id: AtomicU64::new(1),
        })
    }

    pub fn get_or_create(&self, device_id: &str) -> Arc<H3DeviceConnection> {
        self.get_or_create_tracked(device_id).0
    }

    /// Like [`Self::get_or_create`], also reporting whether this call created the connection.
    pub fn get_or_create_tracked(&self, device_id: &str) -> (Arc<H3DeviceConnection>, bool) {
        let existing = self.connections.read().get(device_id).cloned();
        if let Some(existing) = existing
            && !existing.cancel.is_cancelled()
        {
            return (existing, false);
        }
        // A queue overflow removes the runtime sink. Reconnect with a fresh handshake
        // even if the previous SSE stream has not finished tearing down yet.
        let mut created = false;
        let (result, replaced) = {
            let mut connections = self.connections.write();
            let conn = connections.entry(device_id.to_owned()).or_insert_with(|| {
                created = true;
                H3DeviceConnection::new(Arc::clone(&self.runtime), self.keepalive_interval)
            });
            let replaced = if conn.cancel.is_cancelled() {
                created = true;
                Some(std::mem::replace(
                    conn,
                    H3DeviceConnection::new(Arc::clone(&self.runtime), self.keepalive_interval),
                ))
            } else {
                None
            };
            (Arc::clone(conn), replaced)
        };
        if let Some(old) = replaced {
            old.close();
        }
        (result, created)
    }

    pub fn is_current(&self, device_id: &str, expected: &Arc<H3DeviceConnection>) -> bool {
        self.connections
            .read()
            .get(device_id)
            .is_some_and(|c| Arc::ptr_eq(c, expected))
    }

    pub fn open_sse_stream(self: &Arc<Self>, device_id: &str) -> SseDeviceEventStream {
        let (connection, owner_id, sink_id, rx) = {
            let mut owners = self.stream_owners.lock();
            let connection = self.get_or_create(device_id);
            let owner_id = self.next_owner_id.fetch_add(1, Ordering::Relaxed);
            owners.insert(device_id.to_owned(), owner_id);
            let (sink_id, rx) = connection.add_event_sink();
            (connection, owner_id, sink_id, rx)
        };
        SseDeviceEventStream {
            manager: Arc::clone(self),
            device_id: device_id.to_owned(),
            connection,
            owner_id,
            sink_id,
            rx,
        }
    }

    /// Tears down the device connection when the stream `owner_id` still owns it and `connection`
    /// is still the device's current connection. Returns whether it closed the connection.
    ///
    /// The owner check, owner removal, and connection removal happen under one lock, so a
    /// replacement stream opened by a reconnect either installs its owner first (and this call
    /// is a no-op) or opens after this call (and gets a fresh connection). The connection itself
    /// is closed after the lock is released.
    fn release_sse_stream(
        &self,
        device_id: &str,
        owner_id: u64,
        connection: &Arc<H3DeviceConnection>,
    ) -> bool {
        let removed = {
            let mut owners = self.stream_owners.lock();
            if owners.get(device_id) != Some(&owner_id) {
                return false;
            }
            owners.remove(device_id);
            map_remove_if(&self.connections, device_id, |_, current| {
                Arc::ptr_eq(current, connection)
            })
        };
        match removed {
            Some((_, conn)) => {
                conn.close();
                true
            }
            None => false,
        }
    }

    pub fn close(&self, device_id: &str) {
        let removed = {
            let mut owners = self.stream_owners.lock();
            owners.remove(device_id);
            self.connections.write().remove(device_id)
        };
        if let Some(conn) = removed {
            conn.close();
        }
    }

    pub fn close_all(&self) {
        let all: Vec<Arc<H3DeviceConnection>> = {
            let mut owners = self.stream_owners.lock();
            owners.clear();
            self.connections.write().drain().map(|(_, v)| v).collect()
        };
        for conn in all {
            conn.close();
        }
    }
}

pub struct SseDeviceEventStream {
    manager: Arc<H3DeviceConnections>,
    device_id: String,
    connection: Arc<H3DeviceConnection>,
    owner_id: u64,
    sink_id: u64,
    rx: mpsc::Receiver<Bytes>,
}

impl SseDeviceEventStream {
    pub(super) fn conn_state(&self) -> &ConnectionRpcState {
        &self.connection.conn_state
    }
}

impl Stream for SseDeviceEventStream {
    type Item = Result<Bytes, std::convert::Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(bytes))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for SseDeviceEventStream {
    fn drop(&mut self) {
        self.connection.remove_event_sink(self.sink_id);
        self.manager
            .release_sse_stream(&self.device_id, self.owner_id, &self.connection);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_file_changed_frames_are_recognized() {
        assert!(is_workspace_file_changed_frame(
            r#"{"method":"cowork/workspace/fileChanged","params":{"path":"/w/a.txt"}}"#
        ));
        for frame in [
            r#"{"method":"workspace/listChanged","params":{"revision":1}}"#,
            r#"{"method":"item/delta","params":{"text":"cowork/workspace/fileChanged"}}"#,
            "not json cowork/workspace/fileChanged",
        ] {
            assert!(!is_workspace_file_changed_frame(frame), "{frame}");
        }
    }

    async fn test_manager(root: &std::path::Path) -> Arc<H3DeviceConnections> {
        use cowork_storage::{SessionDb, SessionDbOptions, ThreadJournal};
        let session_db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: root.to_path_buf(),
                db_path: Some(root.join("sessions.db")),
                sessions_dir: root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .expect("open session db"),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&session_db)));
        let runtime = Arc::new(ServerRuntimeState::new(
            root.join("workspace"),
            root.join("home"),
            root.join("builtin"),
            HashMap::new(),
            false,
            session_db,
            journal,
            None,
            None,
            None,
            false,
            16,
        ));
        H3DeviceConnections::new(runtime, Duration::from_secs(3600))
    }

    #[tokio::test]
    async fn disconnected_runtime_sink_requires_a_fresh_handshake() {
        let root = tempfile::tempdir().unwrap();
        let manager = test_manager(root.path()).await;
        let old = manager.open_sse_stream("phone");
        manager
            .runtime
            .remove_connection(&old.connection.conn_state.connection_id);
        let (fresh, created) = manager.get_or_create_tracked("phone");
        assert!(created);
        assert!(!Arc::ptr_eq(&old.connection, &fresh));
        assert!(!fresh.conn_state.is_ready());
        drop(old);
        assert!(manager.is_current("phone", &fresh));
        manager.close_all();
    }

    #[tokio::test]
    async fn stalled_sse_stream_does_not_block_other_streams() {
        let root = tempfile::tempdir().unwrap();
        let manager = test_manager(root.path()).await;
        let stale = manager.open_sse_stream("phone");
        let mut active = manager.open_sse_stream("phone");
        active.rx.recv().await.unwrap();
        for _ in 0..=MAX_PENDING_SSE_FRAMES {
            active.connection.send_sse_frame("{}");
            assert!(active.rx.recv().await.is_some());
        }
        assert!(stale.rx.is_closed());
        assert!(!active.rx.is_closed());
        manager.close_all();
    }

    /// A stale stream's cleanup, run after a reconnect installed a new owner on the same shared
    /// connection, must not close the replacement or drop its subscriptions.
    #[tokio::test]
    async fn stale_stream_release_keeps_the_replacement_stream_alive() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_manager(tmp.path()).await;

        let old_stream = manager.open_sse_stream("device-1");
        let old_owner = old_stream.owner_id;
        let shared = Arc::clone(&old_stream.connection);
        let mut new_stream = manager.open_sse_stream("device-1");
        assert!(Arc::ptr_eq(&shared, &new_stream.connection));
        assert_ne!(old_owner, new_stream.owner_id);

        // The old stream's teardown, with its now-stale owner id.
        assert!(!manager.release_sse_stream("device-1", old_owner, &shared));
        drop(old_stream);

        assert!(manager.is_current("device-1", &shared));
        assert!(!shared.closed.load(Ordering::Acquire));
        assert_eq!(
            manager.stream_owners.lock().get("device-1"),
            Some(&new_stream.owner_id)
        );
        assert_eq!(
            new_stream.rx.recv().await.as_deref(),
            Some(&b": cowork events\n\n"[..])
        );
        shared.send_sse_frame(r#"{"method":"ping"}"#);
        assert_eq!(
            new_stream.rx.recv().await.as_deref(),
            Some(&b"data: {\"method\":\"ping\"}\n\n"[..])
        );

        // The current owner's teardown closes the connection; a later stream gets a fresh one.
        let new_owner = new_stream.owner_id;
        assert!(manager.release_sse_stream("device-1", new_owner, &shared));
        assert!(shared.closed.load(Ordering::Acquire));
        assert!(!manager.is_current("device-1", &shared));
        assert!(manager.stream_owners.lock().get("device-1").is_none());
        drop(new_stream);

        let fresh = manager.open_sse_stream("device-1");
        assert!(!Arc::ptr_eq(&shared, &fresh.connection));
        assert!(!fresh.connection.closed.load(Ordering::Acquire));
        manager.close_all();
    }

    /// An owner whose connection was already replaced only clears its ownership.
    #[tokio::test]
    async fn owner_release_leaves_a_replaced_connection_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_manager(tmp.path()).await;

        let stream = manager.open_sse_stream("device-1");
        let stale = Arc::clone(&stream.connection);
        let owner = stream.owner_id;
        // Swap in another connection without touching the owner record.
        let replacement =
            H3DeviceConnection::new(Arc::clone(&manager.runtime), manager.keepalive_interval);
        manager
            .connections
            .write()
            .insert("device-1".to_owned(), Arc::clone(&replacement));

        assert!(!manager.release_sse_stream("device-1", owner, &stale));
        assert!(manager.is_current("device-1", &replacement));
        assert!(!replacement.closed.load(Ordering::Acquire));
        assert!(manager.stream_owners.lock().get("device-1").is_none());
        drop(stream);
        stale.close();
        manager.close_all();
    }
}
