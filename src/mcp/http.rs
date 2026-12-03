//! Lightweight, dependency-free Streamable HTTP server for the embedded MCP
//! endpoint (`127.0.0.1:<port>/mcp`).
//!
//! Uses `std::net::TcpListener` with zero async runtime bloat so Pyxross stays
//! a small, portable single binary on both Linux and Windows.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};

use crate::mcp::protocol::{ERR_PARSE, SERVER_NAME, SERVER_VERSION};

/// Maximum accepted HTTP request body size (32 MiB — ample for large `draw_blit` PNGs).
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Callback invoked for every parsed JSON-RPC 2.0 message.
/// Returning `None` indicates a JSON-RPC notification (responded with `202 Accepted`).
pub type JsonRpcHandler = Arc<dyn Fn(Value) -> Option<Value> + Send + Sync>;

/// Running embedded HTTP server handle. Dropping it stops the listener cleanly.
pub struct McpHttpServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    requests_served: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl McpHttpServer {
    /// Bind to `127.0.0.1:<port>` (pass `0` for an OS-assigned ephemeral port in tests)
    /// and start serving MCP Streamable HTTP requests on a background thread.
    pub fn start(port: u16, handler: JsonRpcHandler) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let addr = listener.local_addr()?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let requests_served = Arc::new(AtomicU64::new(0));

        let shutdown_bg = Arc::clone(&shutdown);
        let served_bg = Arc::clone(&requests_served);
        let session_id = format!("pyxross-{}-{}", std::process::id(), addr.port());

        let thread = thread::Builder::new()
            .name(format!("pyxross-mcp-http-{}", addr.port()))
            .spawn(move || {
                for incoming in listener.incoming() {
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let h = Arc::clone(&handler);
                    let served = Arc::clone(&served_bg);
                    let sid = session_id.clone();
                    let _ = thread::Builder::new()
                        .name("pyxross-mcp-conn".to_owned())
                        .spawn(move || {
                            handle_connection(stream, &h, &served, &sid);
                        });
                }
            })?;

        Ok(Self {
            addr,
            shutdown,
            requests_served,
            thread: Some(thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn requests_served(&self) -> u64 {
        self.requests_served.load(Ordering::Relaxed)
    }

    /// Stop the background listener thread immediately.
    pub fn stop(&mut self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake up blocking `accept()` via a local loopback connection.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection(
    stream: TcpStream,
    handler: &JsonRpcHandler,
    served: &AtomicU64,
    session_id: &str,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);

    // Read request line.
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_response(&mut writer, 400, "Bad Request", "text/plain", b"Bad Request", None);
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    // Read headers.
    let mut content_length: usize = 0;
    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim();
                    if key == "content-length" {
                        if let Ok(len) = val.parse::<usize>() {
                            content_length = len;
                        }
                    } else if key == "transfer-encoding"
                        && val.to_ascii_lowercase().contains("chunked")
                    {
                        is_chunked = true;
                    }
                }
            }
        }
    }

    if content_length > MAX_BODY_BYTES {
        write_response(
            &mut writer,
            413,
            "Payload Too Large",
            "application/json",
            br#"{"error":"payload too large"}"#,
            None,
        );
        return;
    }

    match (method, path) {
        ("OPTIONS", "/mcp" | "/") => {
            write_response(&mut writer, 204, "No Content", "text/plain", b"", Some(session_id));
        }
        ("GET", "/health") => {
            let body = json!({
                "status": "ok",
                "name": SERVER_NAME,
                "version": SERVER_VERSION,
                "protocol": "mcp-streamable-http",
                "requests_served": served.load(Ordering::Relaxed)
            });
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            write_response(&mut writer, 200, "OK", "application/json", &bytes, None);
        }
        ("DELETE", "/mcp" | "/") => {
            write_response(&mut writer, 200, "OK", "application/json", br#"{"closed":true}"#, None);
        }
        ("GET", "/mcp") => {
            write_response(
                &mut writer,
                405,
                "Method Not Allowed",
                "application/json",
                br#"{"error":"Use POST /mcp for JSON-RPC requests"}"#,
                None,
            );
        }
        ("POST", "/mcp" | "/") => {
            let body = if is_chunked {
                match read_chunked_body(&mut reader) {
                    Ok(b) => b,
                    Err(_) => {
                        write_response(
                            &mut writer,
                            400,
                            "Bad Request",
                            "application/json",
                            br#"{"error":"invalid chunked body"}"#,
                            None,
                        );
                        return;
                    }
                }
            } else {
                let mut buf = vec![0u8; content_length];
                if content_length > 0 && reader.read_exact(&mut buf).is_err() {
                    write_response(
                        &mut writer,
                        400,
                        "Bad Request",
                        "application/json",
                        br#"{"error":"incomplete body"}"#,
                        None,
                    );
                    return;
                }
                buf
            };

            let parsed: Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(e) => {
                    let err = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": ERR_PARSE, "message": format!("Parse error: {e}") }
                    });
                    let bytes = serde_json::to_vec(&err).unwrap_or_default();
                    write_response(
                        &mut writer,
                        400,
                        "Bad Request",
                        "application/json",
                        &bytes,
                        Some(session_id),
                    );
                    return;
                }
            };

            served.fetch_add(1, Ordering::Relaxed);

            // Handle both single JSON-RPC object and batch array.
            if let Value::Array(items) = parsed {
                let mut replies = Vec::new();
                for item in items {
                    if let Some(reply) = handler(item) {
                        replies.push(reply);
                    }
                }
                if replies.is_empty() {
                    write_response(
                        &mut writer,
                        202,
                        "Accepted",
                        "application/json",
                        b"",
                        Some(session_id),
                    );
                } else {
                    let bytes = serde_json::to_vec(&Value::Array(replies)).unwrap_or_default();
                    write_response(
                        &mut writer,
                        200,
                        "OK",
                        "application/json",
                        &bytes,
                        Some(session_id),
                    );
                }
            } else {
                match handler(parsed) {
                    Some(reply) => {
                        let bytes = serde_json::to_vec(&reply).unwrap_or_default();
                        write_response(
                            &mut writer,
                            200,
                            "OK",
                            "application/json",
                            &bytes,
                            Some(session_id),
                        );
                    }
                    None => {
                        write_response(
                            &mut writer,
                            202,
                            "Accepted",
                            "application/json",
                            b"",
                            Some(session_id),
                        );
                    }
                }
            }
        }
        _ => {
            write_response(
                &mut writer,
                404,
                "Not Found",
                "application/json",
                br#"{"error":"not found"}"#,
                None,
            );
        }
    }
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line)? == 0 {
            break;
        }
        let hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk size"))?;
        if chunk_len == 0 {
            // Drain trailing CRLF.
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        if out.len() + chunk_len > MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked body too large",
            ));
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        reader.read_exact(&mut out[start..])?;
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
    }
    Ok(out)
}

fn write_response(
    writer: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    session_id: Option<&str>,
) {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: POST, GET, DELETE, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Accept, Mcp-Session-Id, Mcp-Protocol-Version\r\n\
         Connection: close\r\n",
        body.len()
    );
    if let Some(sid) = session_id {
        head.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    head.push_str("\r\n");
    let _ = writer.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = writer.write_all(body);
    }
    let _ = writer.flush();
}

/// Minimal HTTP/1.1 POST client used by `pyxross --mcp` to proxy stdio requests
/// into an already-running GUI instance on `127.0.0.1:<port>/mcp`.
pub fn post_jsonrpc_local(port: u16, payload: &Value) -> Result<Option<Value>, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let body = serde_json::to_vec(payload).map_err(|e| format!("serialize failed: {e}"))?;
    let req = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write failed: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read failed: {e}"))?;

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response".to_owned())?;
    let header_str = String::from_utf8_lossy(&raw[..split]);
    let status_code = header_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);

    let resp_body = &raw[split + 4..];
    if status_code == 202 || resp_body.is_empty() {
        return Ok(None);
    }
    let val: Value =
        serde_json::from_slice(resp_body).map_err(|e| format!("invalid JSON response: {e}"))?;
    Ok(Some(val))
}

/// Quick loopback probe to check whether a Pyxross MCP HTTP server is reachable on `port`.
pub fn is_local_server_alive(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(150)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.write_all(
        format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    let mut buf = Vec::with_capacity(512);
    let _ = stream.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    text.contains("200 OK") && text.contains(SERVER_NAME)
}
