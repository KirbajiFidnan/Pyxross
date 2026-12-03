//! Embedded MCP (Model Context Protocol) server for Pyxross Workshop.
//!
//! Provides:
//! - Live embedded Streamable HTTP server (`127.0.0.1:<port>/mcp`) inside the GUI
//!   with instant `EventLoopProxy` wakeup and full `UndoStack` integration.
//! - CLI stdio mode (`pyxross --mcp` / `pyxross --mcp --headless`) that proxies
//!   to a running GUI instance or runs headlessly against `ProjectStore`.

pub mod base64;
pub mod bridge;
pub mod executor;
pub mod http;
pub mod protocol;
pub mod stdio;
pub mod tools;

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::mcp::bridge::{create_gui_bridge, McpMainReceiver};
use crate::mcp::http::McpHttpServer;

/// Default localhost TCP port for the embedded MCP Streamable HTTP server.
pub const DEFAULT_MCP_PORT: u16 = 17842;

/// Small discovery file written while the GUI MCP server is active so
/// `pyxross --mcp` can auto-attach to the live port.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RuntimeMcpState {
    port: u16,
    pid: u32,
}

fn runtime_state_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join("pyxross").join("mcp_runtime.json"))
}

pub fn read_runtime_port() -> Option<u16> {
    let path = runtime_state_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let state: RuntimeMcpState = serde_json::from_str(&text).ok()?;
    Some(state.port)
}

fn write_runtime_state(port: u16) {
    if let Some(path) = runtime_state_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let state = RuntimeMcpState {
            port,
            pid: std::process::id(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&state) {
            let _ = std::fs::write(path, json);
        }
    }
}

fn clear_runtime_state() {
    if let Some(path) = runtime_state_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Live embedded MCP server controller owned by the GUI `App`.
pub struct EmbeddedMcpServer {
    server: McpHttpServer,
    receiver: McpMainReceiver,
}

impl EmbeddedMcpServer {
    /// Start the embedded MCP Streamable HTTP server on `127.0.0.1:<port>`.
    pub fn start(port: u16, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let (handler, receiver) = create_gui_bridge(wake);
        let server = McpHttpServer::start(port, handler)
            .map_err(|e| format!("failed to bind 127.0.0.1:{port}: {e}"))?;
        write_runtime_state(server.port());
        Ok(Self { server, receiver })
    }

    pub fn port(&self) -> u16 {
        self.server.port()
    }

    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.server.port())
    }

    pub fn requests_served(&self) -> u64 {
        self.server.requests_served()
    }

    pub fn receiver(&self) -> &McpMainReceiver {
        &self.receiver
    }

    pub fn stop(mut self) {
        self.server.stop();
        clear_runtime_state();
    }
}

impl Drop for EmbeddedMcpServer {
    fn drop(&mut self) {
        self.server.stop();
        clear_runtime_state();
    }
}

/// Ready-to-paste MCP client configuration snippet (Streamable HTTP) for
/// Antigravity, Claude Code, Cursor, etc.
pub fn client_config_snippet(port: u16) -> String {
    let val = json!({
        "mcpServers": {
            "pyxross": {
                "serverUrl": format!("http://127.0.0.1:{port}/mcp"),
                "url": format!("http://127.0.0.1:{port}/mcp")
            }
        }
    });
    serde_json::to_string_pretty(&val).unwrap_or_default()
}
