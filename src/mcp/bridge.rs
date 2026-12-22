//! Thread-safe bridge between the background MCP HTTP server thread and the
//! main winit/egui `App` thread.

use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::mcp::http::JsonRpcHandler;
use crate::mcp::protocol::ERR_INTERNAL;

/// Maximum number of pending JSON-RPC calls queued for the main UI thread.
const MAX_PENDING_CALLS: usize = 64;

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
    let (tx, rx): (SyncSender<PendingMcpCall>, Receiver<PendingMcpCall>) =
        mpsc::sync_channel(MAX_PENDING_CALLS);

    let handler: JsonRpcHandler = Arc::new(move |request: Value| {
        let id = request.get("id").cloned();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);

        match tx.try_send(PendingMcpCall {
            request,
            reply: reply_tx,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                return id.map(|req_id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": ERR_INTERNAL,
                            "message": "Pyxross main thread request queue is full"
                        }
                    })
                });
            }
            Err(TrySendError::Disconnected(_)) => {
                return id.map(|req_id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": ERR_INTERNAL,
                            "message": "Pyxross main thread is unavailable"
                        }
                    })
                });
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Condvar, Mutex};
    use std::thread;

    #[test]
    fn bridge_returns_err_internal_when_queue_is_full() {
        let woken = Arc::new((Mutex::new(0usize), Condvar::new()));
        let woken_clone = Arc::clone(&woken);
        let (handler, receiver) = create_gui_bridge(Arc::new(move || {
            let (lock, cvar) = &*woken_clone;
            let mut count = lock.lock().unwrap();
            *count += 1;
            cvar.notify_all();
        }));

        let mut handles = Vec::with_capacity(MAX_PENDING_CALLS);
        for i in 0..MAX_PENDING_CALLS {
            let h = Arc::clone(&handler);
            handles.push(thread::spawn(move || {
                h(json!({ "jsonrpc": "2.0", "id": i, "method": "ping" }))
            }));
        }

        // Wait until all MAX_PENDING_CALLS slots are occupied in the sync_channel.
        {
            let (lock, cvar) = &*woken;
            let mut count = lock.lock().unwrap();
            while *count < MAX_PENDING_CALLS {
                count = cvar.wait(count).unwrap();
            }
        }

        // Next call must fail immediately without blocking.
        let full_resp = handler(json!({ "jsonrpc": "2.0", "id": 999, "method": "ping" }))
            .expect("request with id must return error response");
        assert_eq!(full_resp["id"], 999);
        assert_eq!(full_resp["error"]["code"], ERR_INTERNAL);
        assert_eq!(
            full_resp["error"]["message"],
            "Pyxross main thread request queue is full"
        );

        // Notifications (without id) return None immediately when full.
        let notif_resp = handler(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        assert!(notif_resp.is_none());

        // Drain queued calls and unblock worker threads.
        let pending = receiver.try_drain();
        assert_eq!(pending.len(), MAX_PENDING_CALLS);
        for call in pending {
            let id = call.request["id"].clone();
            let _ = call.reply.send(Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })));
        }

        for handle in handles {
            let res = handle.join().unwrap();
            assert!(res.is_some());
        }
    }

    #[test]
    fn bridge_returns_err_internal_when_receiver_disconnected() {
        let (handler, receiver) = create_gui_bridge(Arc::new(|| {}));
        drop(receiver);

        let resp = handler(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .expect("disconnected bridge must return error");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["error"]["code"], ERR_INTERNAL);
        assert_eq!(resp["error"]["message"], "Pyxross main thread is unavailable");
    }
}
