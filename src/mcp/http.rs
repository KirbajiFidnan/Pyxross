//! Lightweight, dependency-free Streamable HTTP server for the embedded MCP
//! endpoint (`127.0.0.1:<port>/mcp`).
//!
//! Uses `std::net::TcpListener` with zero async runtime bloat so Pyxross stays
//! a small, portable single binary on both Linux and Windows.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};

use crate::mcp::protocol::{ERR_INVALID_REQUEST, ERR_PARSE, SERVER_NAME, SERVER_VERSION};

/// Maximum accepted HTTP request body size (32 MiB — ample for large `draw_blit` PNGs).
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// Maximum accepted HTTP request line length in bytes.
const MAX_REQUEST_LINE_BYTES: usize = 16 * 1024;
/// Maximum accepted HTTP header line length in bytes.
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
/// Maximum accepted chunk-size / trailer line length in bytes.
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
/// Maximum accepted number of HTTP headers per request.
const MAX_HEADERS: usize = 64;
/// Maximum concurrent active HTTP connection threads.
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
/// Maximum number of JSON-RPC requests in a single batch array.
const MAX_BATCH_REQUESTS: usize = 64;
/// Maximum HTTP response size read by `post_jsonrpc_local`.
const MAX_CLIENT_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum HTTP response size read by `is_local_server_alive`.
const MAX_HEALTH_RESPONSE_BYTES: u64 = 64 * 1024;

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_connection(active: &AtomicUsize, max: usize) -> bool {
    let mut cur = active.load(Ordering::Acquire);
    loop {
        if cur >= max {
            return false;
        }
        match active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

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
        let active_connections = Arc::new(AtomicUsize::new(0));

        let shutdown_bg = Arc::clone(&shutdown);
        let served_bg = Arc::clone(&requests_served);
        let active_bg = Arc::clone(&active_connections);
        let session_id = format!("pyxross-{}-{}", std::process::id(), addr.port());

        let thread = thread::Builder::new()
            .name(format!("pyxross-mcp-http-{}", addr.port()))
            .spawn(move || {
                for incoming in listener.incoming() {
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        continue;
                    };
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let acquired = try_acquire_connection(&active_bg, MAX_CONCURRENT_CONNECTIONS);
                    if !acquired {
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                        write_response(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            "application/json",
                            br#"{"error":"server busy"}"#,
                            None,
                        );
                        continue;
                    }
                    let guard = ConnectionGuard(Arc::clone(&active_bg));
                    let h = Arc::clone(&handler);
                    let served = Arc::clone(&served_bg);
                    let sid = session_id.clone();
                    let _ = thread::Builder::new()
                        .name("pyxross-mcp-conn".to_owned())
                        .spawn(move || {
                            let _guard = guard;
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

/// Read a single `\n`-terminated line without buffering more than `max_bytes + 1`
/// bytes when `\n` is absent. Returns `Ok(None)` on clean EOF.
fn read_line_bounded<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    let n = reader.by_ref().take(limit).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "line exceeds maximum length",
        ));
    }
    let s = String::from_utf8(buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(s))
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
    let request_line = match read_line_bounded(&mut reader, MAX_REQUEST_LINE_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => return,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            write_response(&mut writer, 400, "Bad Request", "text/plain", b"Bad Request", None);
            return;
        }
        Err(_) => return,
    };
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
    let mut header_count: usize = 0;
    loop {
        let line = match read_line_bounded(&mut reader, MAX_HEADER_LINE_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                write_response(
                    &mut writer,
                    431,
                    "Request Header Fields Too Large",
                    "text/plain",
                    b"Request Header Fields Too Large",
                    None,
                );
                return;
            }
            Err(_) => return,
        };
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            write_response(
                &mut writer,
                431,
                "Request Header Fields Too Large",
                "text/plain",
                b"Too Many Headers",
                None,
            );
            return;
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
                if items.len() > MAX_BATCH_REQUESTS {
                    let err = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": ERR_INVALID_REQUEST,
                            "message": format!(
                                "Batch size {} exceeds maximum of {MAX_BATCH_REQUESTS}",
                                items.len()
                            )
                        }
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
        let Some(size_line) = read_line_bounded(reader, MAX_CHUNK_LINE_BYTES)? else {
            break;
        };
        let hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk size"))?;
        if chunk_len == 0 {
            // Drain trailing CRLF / trailer line with bounded read.
            let _ = read_line_bounded(reader, MAX_CHUNK_LINE_BYTES)?;
            break;
        }
        if chunk_len > MAX_BODY_BYTES.saturating_sub(out.len()) {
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
    Read::by_ref(&mut stream)
        .take(MAX_CLIENT_RESPONSE_BYTES)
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
    let _ = Read::by_ref(&mut stream)
        .take(MAX_HEALTH_RESPONSE_BYTES)
        .read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    text.contains("200 OK") && text.contains(SERVER_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Condvar, Mutex};

    struct CountingRepeatReader {
        byte: u8,
        remaining: usize,
        bytes_pulled: usize,
    }

    impl Read for CountingRepeatReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.remaining);
            buf[..n].fill(self.byte);
            self.remaining -= n;
            self.bytes_pulled += n;
            Ok(n)
        }
    }

    fn send_raw_http(port: u16, raw: &[u8]) -> String {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        stream.write_all(raw).unwrap();
        stream.flush().unwrap();
        let mut resp = Vec::new();
        let _ = stream.read_to_end(&mut resp);
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[test]
    fn read_line_bounded_rejects_oversized_line_without_buffering_all() {
        let source = CountingRepeatReader {
            byte: b'a',
            remaining: 1_000_000,
            bytes_pulled: 0,
        };
        let mut reader = BufReader::with_capacity(16, source);
        let err = read_line_bounded(&mut reader, 128).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // BufReader pulls in multiples of 16 bytes; must stop well below 1_000_000.
        assert!(reader.get_ref().bytes_pulled <= 128 + 1 + 16);

        let mut ok_reader = BufReader::new(&b"GET /health HTTP/1.1\r\n\r\n"[..]);
        assert_eq!(
            read_line_bounded(&mut ok_reader, 128).unwrap().as_deref(),
            Some("GET /health HTTP/1.1\r\n")
        );
        assert_eq!(
            read_line_bounded(&mut ok_reader, 128).unwrap().as_deref(),
            Some("\r\n")
        );
        assert_eq!(read_line_bounded(&mut ok_reader, 128).unwrap(), None);
    }

    #[test]
    fn http_server_rejects_oversized_header_and_too_many_headers() {
        let handler: JsonRpcHandler = Arc::new(|req| {
            Some(json!({ "jsonrpc": "2.0", "id": req["id"].clone(), "result": "ok" }))
        });
        let server = McpHttpServer::start(0, handler).unwrap();
        let port = server.port();

        // 1. Oversized header line (> MAX_HEADER_LINE_BYTES)
        let big_val = "x".repeat(MAX_HEADER_LINE_BYTES + 128);
        let req_big_hdr = format!(
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Big: {big_val}\r\n\r\n"
        );
        let resp = send_raw_http(port, req_big_hdr.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 431"), "unexpected resp: {resp}");

        // 2. Too many headers (> MAX_HEADERS)
        let mut req_many = String::from("GET /health HTTP/1.1\r\n");
        for i in 0..=MAX_HEADERS {
            req_many.push_str(&format!("X-H-{i}: 1\r\n"));
        }
        req_many.push_str("\r\n");
        let resp = send_raw_http(port, req_many.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 431"), "unexpected resp: {resp}");

        // 3. Oversized request line (> MAX_REQUEST_LINE_BYTES)
        let big_path = "a".repeat(MAX_REQUEST_LINE_BYTES + 64);
        let req_big_line = format!("GET /{big_path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let resp = send_raw_http(port, req_big_line.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 400"), "unexpected resp: {resp}");

        // 4. Oversized chunk-size line (> MAX_CHUNK_LINE_BYTES)
        let big_chunk_ext = "0;".to_owned() + &"b".repeat(MAX_CHUNK_LINE_BYTES + 64) + "\r\n\r\n";
        let req_chunk = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n{big_chunk_ext}"
        );
        let resp = send_raw_http(port, req_chunk.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 400"), "unexpected resp: {resp}");
    }

    #[test]
    fn http_server_enforces_batch_size_limit() {
        let called = Arc::new(AtomicUsize::new(0));
        let called_clone = Arc::clone(&called);
        let handler: JsonRpcHandler = Arc::new(move |req| {
            called_clone.fetch_add(1, Ordering::Relaxed);
            Some(json!({ "jsonrpc": "2.0", "id": req["id"].clone(), "result": true }))
        });
        let server = McpHttpServer::start(0, handler).unwrap();
        let port = server.port();

        // Batch of MAX_BATCH_REQUESTS + 1 must be rejected cleanly before invoking handler.
        let oversized: Vec<Value> = (0..=MAX_BATCH_REQUESTS)
            .map(|i| json!({ "jsonrpc": "2.0", "id": i, "method": "ping" }))
            .collect();
        let err_resp = post_jsonrpc_local(port, &Value::Array(oversized))
            .unwrap()
            .expect("oversized batch must return JSON-RPC error");
        assert_eq!(err_resp["error"]["code"], ERR_INVALID_REQUEST);
        assert_eq!(called.load(Ordering::Relaxed), 0);

        // Batch of exact MAX_BATCH_REQUESTS must succeed.
        let exact: Vec<Value> = (0..MAX_BATCH_REQUESTS)
            .map(|i| json!({ "jsonrpc": "2.0", "id": i, "method": "ping" }))
            .collect();
        let ok_resp = post_jsonrpc_local(port, &Value::Array(exact))
            .unwrap()
            .expect("exact-limit batch must succeed");
        assert_eq!(ok_resp.as_array().unwrap().len(), MAX_BATCH_REQUESTS);
        assert_eq!(called.load(Ordering::Relaxed), MAX_BATCH_REQUESTS);
    }

    #[test]
    fn http_server_enforces_max_concurrent_connections_with_503() {
        let entered = Arc::new((Mutex::new(0usize), Condvar::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));

        let entered_h = Arc::clone(&entered);
        let gate_h = Arc::clone(&gate);
        let handler: JsonRpcHandler = Arc::new(move |req| {
            {
                let (lock, cvar) = &*entered_h;
                let mut count = lock.lock().unwrap();
                *count += 1;
                cvar.notify_all();
            }
            {
                let (lock, cvar) = &*gate_h;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            Some(json!({ "jsonrpc": "2.0", "id": req["id"].clone(), "result": "ok" }))
        });

        let server = McpHttpServer::start(0, handler).unwrap();
        let port = server.port();

        let mut handles = Vec::with_capacity(MAX_CONCURRENT_CONNECTIONS);
        for i in 0..MAX_CONCURRENT_CONNECTIONS {
            handles.push(thread::spawn(move || {
                post_jsonrpc_local(
                    port,
                    &json!({ "jsonrpc": "2.0", "id": i, "method": "ping" }),
                )
            }));
        }

        // Wait deterministically until all MAX_CONCURRENT_CONNECTIONS slots are active.
        {
            let (lock, cvar) = &*entered;
            let mut count = lock.lock().unwrap();
            while *count < MAX_CONCURRENT_CONNECTIONS {
                count = cvar.wait(count).unwrap();
            }
        }

        // Connection MAX_CONCURRENT_CONNECTIONS + 1 must receive 503 Service Unavailable.
        let busy_resp = send_raw_http(
            port,
            b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert!(
            busy_resp.starts_with("HTTP/1.1 503 Service Unavailable"),
            "expected 503, got: {busy_resp}"
        );

        // Release all active connections and ensure every client succeeded.
        {
            let (lock, cvar) = &*gate;
            let mut open = lock.lock().unwrap();
            *open = true;
            cvar.notify_all();
        }
        for handle in handles {
            let res = handle.join().unwrap().unwrap();
            assert!(res.is_some());
        }
    }

    #[test]
    fn connection_guard_decrements_even_on_panic() {
        let counter = Arc::new(AtomicUsize::new(1));
        let c = Arc::clone(&counter);
        let res = std::panic::catch_unwind(move || {
            let _guard = ConnectionGuard(c);
            panic!("simulated handler panic");
        });
        assert!(res.is_err());
        assert_eq!(counter.load(Ordering::Acquire), 0);
    }
}
