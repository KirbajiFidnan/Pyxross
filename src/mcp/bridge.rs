//! Thread-safe bridge between the background MCP HTTP server thread and the
//! main winit/egui `App` thread.

use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::mcp::http::JsonRpcHandler;
use crate::mcp::protocol::ERR_INTERNAL;

/// A single pending JSON-RPC call queued for execution on the main UI thread.
pub struct PendingMcpCall {
    pub request: Value,
    pub reply: SyncSender<Option<Value>>,
}

/// Main-thread receiving end owned by `App`.
pub struct McpMainReceiver {
    rx: Receiver<PendingMcpCall>,
}

impl McpMainReceiver {
    /// Drain all currently queued MCP calls without blocking.
    pub fn try_drain(&self) -> Vec<PendingMcpCall> {
        let mut out = Vec::new();
        while let Ok(call) = self.rx.try_recv() {
            out.push(call);
        }
        out
    }
}

/// Create a paired `(JsonRpcHandler, McpMainReceiver)`.
///
/// Whenever the HTTP thread receives a request, it enqueues a [`PendingMcpCall`],
/// invokes `wake()` (which notifies the `winit` event loop via `EventLoopProxy`),
/// and blocks until the main thread executes the call and sends back the reply.
pub fn create_gui_bridge(
    wake: Arc<dyn Fn() + Send + Sync>,
) -> (JsonRpcHandler, McpMainReceiver) {
    let (tx, rx): (Sender<PendingMcpCall>, Receiver<PendingMcpCall>) = mpsc::channel();
    let tx = Arc::new(std::sync::Mutex::new(tx));

    let handler: JsonRpcHandler = Arc::new(move |request: Value| {
        let id = request.get("id").cloned();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);

        let send_ok = tx
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .send(PendingMcpCall {
                        request,
                        reply: reply_tx,
                    })
                    .ok()
            })
            .is_some();

        if !send_ok {
            return id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": ERR_INTERNAL, "message": "Pyxross main thread is unavailable" }
                })
            });
        }

        wake();

        match reply_rx.recv_timeout(Duration::from_secs(25)) {
            Ok(resp) => resp,
            Err(_) => id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": ERR_INTERNAL, "message": "Timed out waiting for Pyxross main thread" }
                })
            }),
        }
    });

    (handler, McpMainReceiver { rx })
}
