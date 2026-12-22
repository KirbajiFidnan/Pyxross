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
use crate::mcp::protocol::{ERR_INTERNAL, ERR_INVALID_REQUEST, ERR_PARSE};
use crate::mcp::read_runtime_port;
use crate::ui::project::ProjectStore;

/// Maximum accepted single-line JSON-RPC request size on stdio (32 MiB).
const MAX_STDIO_LINE_BYTES: usize = 32 * 1024 * 1024;

enum StdioLine {
    Eof,
    Line(String),
    TooLong,
}

/// Read a single `\n`-delimited line up to `max_bytes`. If the line exceeds
/// `max_bytes` without `\n`, drain until `\n` (or EOF) without buffering in RAM.
fn read_stdio_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<StdioLine> {
    let mut buf = Vec::new();
    let mut total_read: usize = 0;
    let mut too_long = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            if total_read == 0 {
                return Ok(StdioLine::Eof);
            }
            break;
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = nl_pos + 1;
            if !too_long && total_read.saturating_add(take_len) <= max_bytes {
                buf.extend_from_slice(&available[..take_len]);
            } else {
                too_long = true;
                buf = Vec::new();
            }
            reader.consume(take_len);
            break;
        } else {
            let avail_len = available.len();
            if !too_long && total_read.saturating_add(avail_len) <= max_bytes {
                buf.extend_from_slice(available);
            } else {
                too_long = true;
                if !buf.is_empty() {
                    buf = Vec::new();
                }
            }
            total_read = total_read.saturating_add(avail_len);
            reader.consume(avail_len);
        }
    }

    if too_long {
        return Ok(StdioLine::TooLong);
    }

    if buf.ends_with(b"\n") {
        buf.pop();
        if buf.ends_with(b"\r") {
            buf.pop();
        }
    }

    let s = String::from_utf8(buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(StdioLine::Line(s))
}

fn run_stdio_loop<R: BufRead, W: Write>(
    reader: &mut R,
    out: &mut W,
    max_line_bytes: usize,
    mut dispatch: impl FnMut(Value) -> Option<Value>,
) {
    loop {
        let line = match read_stdio_line(reader, max_line_bytes) {
            Ok(StdioLine::Eof) => break,
            Ok(StdioLine::TooLong) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": ERR_INVALID_REQUEST,
                        "message": format!("Request line exceeds maximum size of {max_line_bytes} bytes")
                    }
                });
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
            Ok(StdioLine::Line(s)) => s,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": ERR_PARSE, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
            Err(_) => break,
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

        if let Some(resp) = dispatch(parsed) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}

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
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    run_stdio_loop(&mut reader, &mut out, MAX_STDIO_LINE_BYTES, |parsed| {
        if let Some(port) = proxy_port {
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
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    struct OversizedLineReader {
        oversized_remaining: usize,
        emitted_newline: bool,
        tail: &'static [u8],
        tail_pos: usize,
    }

    impl Read for OversizedLineReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.oversized_remaining > 0 {
                let n = buf.len().min(self.oversized_remaining);
                buf[..n].fill(b'a');
                self.oversized_remaining -= n;
                return Ok(n);
            }
            if !self.emitted_newline {
                if buf.is_empty() {
                    return Ok(0);
                }
                buf[0] = b'\n';
                self.emitted_newline = true;
                return Ok(1);
            }
            if self.tail_pos < self.tail.len() {
                let n = buf.len().min(self.tail.len() - self.tail_pos);
                buf[..n].copy_from_slice(&self.tail[self.tail_pos..self.tail_pos + n]);
                self.tail_pos += n;
                return Ok(n);
            }
            Ok(0)
        }
    }

    #[test]
    fn stdio_rejects_oversized_line_without_oom_and_continues() {
        let source = OversizedLineReader {
            oversized_remaining: MAX_STDIO_LINE_BYTES + 4096,
            emitted_newline: false,
            tail: br#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#.as_slice(),
            tail_pos: 0,
        };
        let mut reader = BufReader::with_capacity(8192, source);
        let mut out = Vec::new();

        run_stdio_loop(&mut reader, &mut out, MAX_STDIO_LINE_BYTES, |req| {
            Some(json!({
                "jsonrpc": "2.0",
                "id": req["id"].clone(),
                "result": { "ok": true }
            }))
        });

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let err: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(err["id"], Value::Null);
        assert_eq!(err["error"]["code"], ERR_INVALID_REQUEST);

        let ok: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(ok["id"], 42);
        assert_eq!(ok["result"]["ok"], true);
    }

    #[test]
    fn stdio_oversized_line_without_newline_at_eof_returns_error() {
        let source = OversizedLineReader {
            oversized_remaining: 512,
            emitted_newline: true, // skip newline, go straight to EOF
            tail: b"",
            tail_pos: 0,
        };
        let mut reader = BufReader::with_capacity(64, source);
        let mut out = Vec::new();

        run_stdio_loop(&mut reader, &mut out, 128, |_| {
            panic!("handler must not be called for oversized line");
        });

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let err: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(err["id"], Value::Null);
        assert_eq!(err["error"]["code"], ERR_INVALID_REQUEST);
    }
}
