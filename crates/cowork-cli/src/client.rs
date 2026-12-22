use std::collections::VecDeque;
use std::time::Duration;

use cowork_protocol::{
    JsonRpcLiteClientResponse, JsonRpcLiteId, JsonRpcLiteNotification, JsonRpcLiteRequest,
    WEBSOCKET_SUBPROTOCOL,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

/// A request the server answered with a JSON-RPC error, or that got no reply in time. The
/// connection is still usable afterwards, so the REPL reports these and keeps accepting input
/// (TS `tryRequest`); transport failures (closed socket, send/read errors) are not this type.
#[derive(Debug, thiserror::Error)]
pub enum RpcRequestError {
    #[error("{message} (code {code})")]
    ErrorResponse { code: i64, message: String },
    #[error("Timed out waiting for response to {method}")]
    TimedOut { method: String },
}

#[derive(Debug, Clone)]
pub enum InboundRpcEvent {
    Notification(JsonRpcLiteNotification),
    ServerRequest(JsonRpcLiteRequest),
}

/// JSON-RPC-lite WebSocket client (`cowork.jsonrpc.v1`) for `cowork-cli`.
pub struct ReplRpcClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: i64,
    pub pending_events: VecDeque<InboundRpcEvent>,
}

impl ReplRpcClient {
    pub async fn connect_and_handshake(
        ws_url: &str,
        access_token: Option<&str>,
        version: &str,
    ) -> anyhow::Result<Self> {
        let mut req = ws_url.into_client_request()?;
        if let Some(token) = access_token {
            let headers = req.headers_mut();
            headers.insert("X-Cowork-Browser-Token", HeaderValue::from_str(token)?);
        }
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(WEBSOCKET_SUBPROTOCOL),
        );
        let (ws, _) = connect_async(req).await?;
        let mut client = Self {
            ws,
            next_id: 1,
            pending_events: VecDeque::new(),
        };

        let _ = client
            .request(
                "initialize",
                Some(json!({
                    "clientInfo": {
                        "name": "cowork-cli",
                        "version": version,
                    },
                    "capabilities": {
                        "experimentalApi": true,
                        "toolRetryLineage": true,
                    }
                })),
            )
            .await?;

        client.notify("initialized", None).await?;
        Ok(client)
    }

    pub async fn notify(&mut self, method: &str, params: Option<Value>) -> anyhow::Result<()> {
        let frame = JsonRpcLiteNotification {
            method: method.to_owned(),
            params,
        };
        let raw = serde_json::to_string(&frame)?;
        self.ws.send(WsMessage::Text(raw.into())).await?;
        Ok(())
    }

    pub async fn respond_to_server_request(
        &mut self,
        id: JsonRpcLiteId,
        result: Value,
    ) -> anyhow::Result<()> {
        let frame = JsonRpcLiteClientResponse {
            id,
            result: Some(result),
            error: None,
        };
        let raw = serde_json::to_string(&frame)?;
        self.ws.send(WsMessage::Text(raw.into())).await?;
        Ok(())
    }

    pub fn clear_pending_events(&mut self) {
        self.pending_events.clear();
    }

    fn buffer_non_response_frame(&mut self, val: &Value) {
        let Some(m) = val.get("method").and_then(Value::as_str) else {
            return;
        };
        if let Some(raw_id) = val.get("id")
            && let Ok(parsed_id) = serde_json::from_value::<JsonRpcLiteId>(raw_id.clone())
        {
            self.pending_events
                .push_back(InboundRpcEvent::ServerRequest(JsonRpcLiteRequest {
                    id: parsed_id,
                    method: m.to_owned(),
                    params: val.get("params").cloned(),
                }));
        } else {
            self.pending_events
                .push_back(InboundRpcEvent::Notification(JsonRpcLiteNotification {
                    method: m.to_owned(),
                    params: val.get("params").cloned(),
                }));
        }
    }

    pub async fn request(&mut self, method: &str, params: Option<Value>) -> anyhow::Result<Value> {
        self.request_with_timeout(method, params, Duration::from_secs(30))
            .await
    }

    pub(crate) async fn request_with_timeout(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;

        let req = JsonRpcLiteRequest {
            id: JsonRpcLiteId::Number(id),
            method: method.to_owned(),
            params,
        };
        let raw = serde_json::to_string(&req)?;
        self.ws.send(WsMessage::Text(raw.into())).await?;

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let next_msg = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| RpcRequestError::TimedOut {
                    method: method.to_owned(),
                })?
                .ok_or_else(|| anyhow::anyhow!("WebSocket closed while awaiting {method}"))??;

            let text = match next_msg {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                WsMessage::Close(_) => {
                    anyhow::bail!("Server closed WebSocket connection");
                }
                _ => continue,
            };

            let val: Value = serde_json::from_str(&text)?;
            if val.get("id") == Some(&json!(id)) && val.get("method").is_none() {
                if let Some(err) = val.get("error") {
                    let message = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("JSON-RPC error")
                        .to_owned();
                    let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
                    return Err(RpcRequestError::ErrorResponse { code, message }.into());
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }

            self.buffer_non_response_frame(&val);
        }
    }

    pub async fn next_inbound_event(&mut self) -> anyhow::Result<InboundRpcEvent> {
        if let Some(ev) = self.pending_events.pop_front() {
            return Ok(ev);
        }

        loop {
            let next_msg = self
                .ws
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("WebSocket closed during active turn"))??;

            let text = match next_msg {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                WsMessage::Close(_) => {
                    anyhow::bail!("Server closed WebSocket connection");
                }
                _ => continue,
            };

            let val: Value = serde_json::from_str(&text)?;
            if let Some(m) = val.get("method").and_then(Value::as_str) {
                if let Some(raw_id) = val.get("id")
                    && let Ok(parsed_id) = serde_json::from_value::<JsonRpcLiteId>(raw_id.clone())
                {
                    return Ok(InboundRpcEvent::ServerRequest(JsonRpcLiteRequest {
                        id: parsed_id,
                        method: m.to_owned(),
                        params: val.get("params").cloned(),
                    }));
                }
                return Ok(InboundRpcEvent::Notification(JsonRpcLiteNotification {
                    method: m.to_owned(),
                    params: val.get("params").cloned(),
                }));
            }
        }
    }

    pub async fn drain_brief_notifications(&mut self, wait_ms: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, self.ws.next()).await {
            if let WsMessage::Text(t) = msg
                && let Ok(val) = serde_json::from_str::<Value>(t.as_str())
            {
                self.buffer_non_response_frame(&val);
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[allow(clippy::result_large_err)]
    async fn spawn_mock_ws_server<F, Fut>(handler: F) -> String
    where
        F: FnOnce(tokio_tungstenite::WebSocketStream<TcpStream>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = accept_hdr_async(stream, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(WEBSOCKET_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .expect("handshake");
            handler(ws).await;
        });
        format!("ws://{addr}/ws")
    }

    async fn handle_initialize(ws: &mut tokio_tungstenite::WebSocketStream<TcpStream>) {
        // Expect initialize request (id: 1)
        let msg = ws.next().await.expect("init req").expect("ok");
        let val: Value = serde_json::from_str(msg.to_text().expect("text")).expect("json");
        assert_eq!(val["method"], "initialize");
        let resp = json!({ "id": val["id"], "result": {} });
        ws.send(WsMessage::Text(resp.to_string().into()))
            .await
            .expect("send init resp");
        // Expect initialized notification
        let msg = ws.next().await.expect("initialized").expect("ok");
        let val: Value = serde_json::from_str(msg.to_text().expect("text")).expect("json");
        assert_eq!(val["method"], "initialized");
    }

    #[tokio::test]
    async fn request_with_timeout_uses_fixed_total_deadline_under_continuous_frames() {
        let url = spawn_mock_ws_server(|mut ws| async move {
            handle_initialize(&mut ws).await;
            let _req = ws.next().await;
            // Emit notifications & pings every 25ms without ever answering the RPC.
            for idx in 0..20 {
                let _ = ws.send(WsMessage::Ping(vec![1, 2, 3].into())).await;
                let notif = json!({
                    "method": "item/agentMessage/delta",
                    "params": { "threadId": "th-1", "delta": format!("chunk-{idx}") }
                });
                if ws
                    .send(WsMessage::Text(notif.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;

        let mut client = ReplRpcClient::connect_and_handshake(&url, None, "0.1.0-test")
            .await
            .expect("connect");

        let started = std::time::Instant::now();
        let err = client
            .request_with_timeout("turn/interrupt", None, Duration::from_millis(120))
            .await
            .expect_err("must time out despite continuous frames");
        let elapsed = started.elapsed();

        assert!(
            matches!(
                err.downcast_ref::<RpcRequestError>(),
                Some(RpcRequestError::TimedOut { method }) if method == "turn/interrupt"
            ),
            "unexpected error: {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "request took too long ({elapsed:?}), deadline was reset on frames"
        );
        client.close().await;
    }

    #[tokio::test]
    async fn buffered_notifications_and_server_requests_preserve_fifo_and_clear_together() {
        let url = spawn_mock_ws_server(|mut ws| async move {
            handle_initialize(&mut ws).await;
            let req_msg = ws.next().await.expect("rpc req").expect("ok");
            let req_val: Value =
                serde_json::from_str(req_msg.to_text().expect("text")).expect("json");
            // Send Notification N1, then ServerRequest R2, then Notification N3, then RPC response.
            let n1 = json!({
                "method": "item/started",
                "params": { "threadId": "th-1", "item": { "type": "toolCall", "toolName": "bash" } }
            });
            let r2 = json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "th-1", "command": "echo hi" }
            });
            let n3 = json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "th-1", "delta": "after" }
            });
            let resp = json!({ "id": req_val["id"], "result": { "ok": true } });
            for frame in [n1, r2, n3, resp] {
                ws.send(WsMessage::Text(frame.to_string().into()))
                    .await
                    .expect("send frame");
            }
            // Keep socket open briefly for client reads.
            let _ = ws.next().await;
        })
        .await;

        let mut client = ReplRpcClient::connect_and_handshake(&url, None, "0.1.0-test")
            .await
            .expect("connect");

        let res = client
            .request("turn/start", Some(json!({ "threadId": "th-1" })))
            .await
            .expect("turn/start");
        assert_eq!(res["ok"], true);

        // Drain must preserve causal FIFO order: N1 -> R2 -> N3.
        match client.next_inbound_event().await.expect("ev1") {
            InboundRpcEvent::Notification(n) => assert_eq!(n.method, "item/started"),
            other => panic!("expected Notification N1 first, got {other:?}"),
        }
        match client.next_inbound_event().await.expect("ev2") {
            InboundRpcEvent::ServerRequest(r) => {
                assert_eq!(r.method, "item/commandExecution/requestApproval");
                assert_eq!(r.id, JsonRpcLiteId::Number(99));
            }
            other => panic!("expected ServerRequest R2 second, got {other:?}"),
        }
        match client.next_inbound_event().await.expect("ev3") {
            InboundRpcEvent::Notification(n) => assert_eq!(n.method, "item/agentMessage/delta"),
            other => panic!("expected Notification N3 third, got {other:?}"),
        }

        // Verify clear_pending_events removes both notifications and server requests.
        client.buffer_non_response_frame(&json!({
            "id": 100,
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "th-old" }
        }));
        client.buffer_non_response_frame(&json!({
            "method": "item/started",
            "params": { "threadId": "th-old" }
        }));
        assert_eq!(client.pending_events.len(), 2);
        client.clear_pending_events();
        assert!(client.pending_events.is_empty());

        client.close().await;
    }
}
