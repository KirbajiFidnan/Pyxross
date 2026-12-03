//! Stdio JSON-RPC 2.0 transport for `pyxross --mcp` (and `--mcp --headless`).
//!
//! When `--headless` is NOT passed and a live Pyxross GUI MCP server is detected
//! on `127.0.0.1:<port>`, stdio requests are transparently proxied into the live
//! GUI so the user sees edits in real time. Otherwise it runs directly against a
//! headless `ProjectStore`.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

use crate::mcp::executor::handle_jsonrpc;
use crate::mcp::http::{is_local_server_alive, post_jsonrpc_local};
use crate::mcp::protocol::{ERR_INTERNAL, ERR_PARSE};
use crate::mcp::read_runtime_port;
use crate::ui::project::ProjectStore;

/// Run the stdio MCP server loop until EOF on stdin.
pub fn run_stdio_mcp(force_headless: bool, override_port: Option<u16>) {
    let proxy_port = if force_headless {
        None
    } else {
        let candidate = override_port
            .or_else(read_runtime_port)
            .unwrap_or(crate::mcp::DEFAULT_MCP_PORT);
        if is_local_server_alive(candidate) {
            Some(candidate)
        } else {
            None
        }
    };

    let mut headless_store = if proxy_port.is_none() {
        let mut s = ProjectStore::default();
        let _ = s.new_project("Untitled", 64, 64);
        Some(s)
    } else {
        None
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": ERR_PARSE, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
        };

        let reply = if let Some(port) = proxy_port {
            match post_jsonrpc_local(port, &parsed) {
                Ok(resp) => resp,
                Err(e) => parsed.get("id").cloned().map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": ERR_INTERNAL, "message": format!("GUI proxy error: {e}") }
                    })
                }),
            }
        } else if let Some(store) = headless_store.as_mut() {
            handle_jsonrpc(store, parsed).0
        } else {
            None
        };

        if let Some(resp) = reply {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}
