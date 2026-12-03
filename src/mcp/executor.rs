//! Core MCP JSON-RPC 2.0 dispatcher operating on `&mut ProjectStore`.
//!
//! Used identically by both the live GUI main thread (via `bridge.rs`) and
//! the headless CLI `--mcp` mode (via `stdio.rs`).

use serde_json::{json, Value};

use crate::mcp::base64;
use crate::mcp::protocol::{
    initialize_result, JsonRpcRequest, JsonRpcResponse, ResourceContent, ResourceDef,
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND,
};
use crate::mcp::tools::{
    all_tool_defs, dispatch_tool, project_summary_json, vision::encode_project_preview_png,
};
use crate::ui::project::ProjectStore;

/// All read-only MCP resources exposed by Pyxross.
pub fn all_resource_defs() -> Vec<ResourceDef> {
    vec![
        ResourceDef {
            uri: "pyxross://workspace/state",
            name: "Workspace State",
            description: "Live JSON snapshot of open projects and the active project's full state.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/manifest",
            name: "Current Project Manifest",
            description: "Serialized .pyxross manifest metadata of the active project.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/preview.png",
            name: "Current Canvas Preview PNG",
            description: "Composite PNG image of the active project's canvas.",
            mime_type: "image/png",
        },
    ]
}

/// Handle a single JSON-RPC 2.0 message against `store`.
///
/// Returns `(response_opt, mutated)` where:
/// - `response_opt` is `None` for notifications (no `id` field).
/// - `mutated` is `true` when the call modified project/canvas/camera/tool state.
pub fn handle_jsonrpc(store: &mut ProjectStore, raw: Value) -> (Option<Value>, bool) {
    let req: JsonRpcRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => {
            return (
                Some(
                    JsonRpcResponse::err(
                        Value::Null,
                        ERR_INVALID_REQUEST,
                        format!("Invalid JSON-RPC request: {e}"),
                    )
                    .to_value(),
                ),
                false,
            );
        }
    };

    // Notifications (no `id`) receive no JSON-RPC response.
    let Some(id) = req.id else {
        return (None, false);
    };

    let params = req.params.unwrap_or_else(|| json!({}));

    match req.method.as_str() {
        "initialize" => {
            let client_ver = params.get("protocolVersion").and_then(|v| v.as_str());
            let res = initialize_result(client_ver);
            (Some(JsonRpcResponse::ok(id, res).to_value()), false)
        }
        "ping" => (Some(JsonRpcResponse::ok(id, json!({})).to_value()), false),
        "tools/list" => {
            let tools = all_tool_defs();
            (
                Some(JsonRpcResponse::ok(id, json!({ "tools": tools })).to_value()),
                false,
            )
        }
        "tools/call" => {
            let Some(tool_name) = params.get("name").and_then(|v| v.as_str()) else {
                return (
                    Some(
                        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "tools/call requires 'name'")
                            .to_value(),
                    ),
                    false,
                );
            };
            let tool_args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (call_res, mutated) = dispatch_tool(store, tool_name, &tool_args);
            (
                Some(JsonRpcResponse::ok(id, call_res.to_value()).to_value()),
                mutated,
            )
        }
        "resources/list" => {
            let resources = all_resource_defs();
            (
                Some(JsonRpcResponse::ok(id, json!({ "resources": resources })).to_value()),
                false,
            )
        }
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(|v| v.as_str()) else {
                return (
                    Some(
                        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "resources/read requires 'uri'")
                            .to_value(),
                    ),
                    false,
                );
            };
            match read_resource(store, uri) {
                Ok(content) => (
                    Some(JsonRpcResponse::ok(id, json!({ "contents": [content] })).to_value()),
                    false,
                ),
                Err(msg) => (
                    Some(JsonRpcResponse::err(id, ERR_INVALID_PARAMS, msg).to_value()),
                    false,
                ),
            }
        }
        other => (
            Some(
                JsonRpcResponse::err(id, ERR_METHOD_NOT_FOUND, format!("Unknown method: {other}"))
                    .to_value(),
            ),
            false,
        ),
    }
}

fn read_resource(store: &ProjectStore, uri: &str) -> Result<ResourceContent, String> {
    match uri {
        "pyxross://workspace/state" => {
            let tabs: Vec<Value> = store
                .tabs()
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.id.raw(),
                        "name": t.name,
                        "active": t.active,
                        "dirty": t.dirty
                    })
                })
                .collect();
            let payload = json!({
                "projects": tabs,
                "active_project": project_summary_json(store.current())
            });
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(serde_json::to_string_pretty(&payload).unwrap_or_default()),
                blob: None,
            })
        }
        "pyxross://project/current/manifest" => {
            let doc = store.current().to_document();
            let text = serde_json::to_string_pretty(&doc).map_err(|e| format!("{e}"))?;
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(text),
                blob: None,
            })
        }
        "pyxross://project/current/preview.png" => {
            let png = encode_project_preview_png(store.current())?;
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "image/png".to_owned(),
                text: None,
                blob: Some(base64::encode(&png)),
            })
        }
        _ => Err(format!("Unknown resource URI: {uri}")),
    }
}
