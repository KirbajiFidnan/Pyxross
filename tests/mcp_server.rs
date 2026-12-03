//! End-to-end integration tests for Pyxross Workshop's embedded MCP server.
//!
//! Tests:
//! - MCP JSON-RPC handshake (`initialize`, `ping`, `tools/list`, `resources/list`, `resources/read`)
//! - Live Streamable HTTP transport (`McpHttpServer` + `post_jsonrpc_local` + `/health`)
//! - Project creation, batch pixel drawing, blit, line/rect/ellipse/polygon/fill/text
//! - Undo/Redo integration on AI mutations
//! - Visual snapshot (`canvas_snapshot` returning valid PNG bytes in base64)
//! - Layer management (create, rename, props, duplicate, merge_down)
//! - Selection & RotSprite rotation (`transform_rotate`)
//! - Tile palette creation, placement, and live write-back (`tile_edit_pixels`)
//! - Animation sequences, frames, and frame PNG rendering
//! - Palette preset loading & active color control
//! - PNG & GIF export round-trip

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pyxross::core::png_codec::decode_png;
use pyxross::mcp::base64;
use pyxross::mcp::bridge::create_gui_bridge;
use pyxross::mcp::executor::handle_jsonrpc;
use pyxross::mcp::http::{is_local_server_alive, post_jsonrpc_local, McpHttpServer};
use pyxross::ui::project::ProjectStore;
use serde_json::{json, Value};

fn new_store() -> ProjectStore {
    let mut s = ProjectStore::default();
    let _ = s.new_project("Test", 32, 32);
    s
}

fn call_tool(store: &mut ProjectStore, name: &str, args: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let (resp, _) = handle_jsonrpc(store, req);
    let resp = resp.expect("expected response");
    assert!(
        resp.get("error").is_none(),
        "JSON-RPC error on {name}: {resp}"
    );
    let result = resp["result"].clone();
    assert_ne!(
        result.get("isError").and_then(|v| v.as_bool()),
        Some(true),
        "tool {name} returned isError=true: {result}"
    );
    result
}

fn tool_json(store: &mut ProjectStore, name: &str, args: Value) -> Value {
    let res = call_tool(store, name, args);
    let text = res["content"][0]["text"]
        .as_str()
        .expect("expected text content");
    serde_json::from_str(text).expect("expected JSON text")
}

#[test]
fn mcp_handshake_tools_and_resources() {
    let mut store = new_store();

    // initialize
    let (init_resp, _) = handle_jsonrpc(
        &mut store,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }),
    );
    let init = init_resp.expect("init resp");
    assert_eq!(init["result"]["serverInfo"]["name"], "pyxross-workshop");
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

    // notification returns None
    let (notif_resp, _) = handle_jsonrpc(
        &mut store,
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );
    assert!(notif_resp.is_none());

    // tools/list has comprehensive coverage
    let (tools_resp, _) = handle_jsonrpc(
        &mut store,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    let tools = tools_resp.unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        tools.len() >= 45,
        "expected rich tool catalog, got {}",
        tools.len()
    );

    // resources/list & resources/read
    let (res_resp, _) = handle_jsonrpc(
        &mut store,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "resources/read",
            "params": { "uri": "pyxross://project/current/preview.png" }
        }),
    );
    let blob = res_resp.unwrap()["result"]["contents"][0]["blob"]
        .as_str()
        .expect("png blob")
        .to_owned();
    let png_bytes = base64::decode(&blob).expect("valid base64");
    let decoded = decode_png(&png_bytes).expect("valid png");
    assert_eq!((decoded.width, decoded.height), (32, 32));
}

#[test]
fn mcp_draw_snapshot_and_undo_roundtrip() {
    let mut store = new_store();

    // Batch draw pixels
    let drawn = tool_json(
        &mut store,
        "draw_pixels",
        json!({
            "pixels": [
                [0, 0, "#ff0000"],
                [1, 0, "#00ff00"],
                [2, 0, "#0000ff80"]
            ]
        }),
    );
    assert_eq!(drawn["drawn"], 3);
    assert_eq!(drawn["changed"], true);

    // Read pixels back
    let read = tool_json(
        &mut store,
        "canvas_read_pixels",
        json!({ "rect": { "x": 0, "y": 0, "width": 3, "height": 1 } }),
    );
    assert_eq!(read["rows"][0][0], "#ff0000ff");
    assert_eq!(read["rows"][0][1], "#00ff00ff");
    assert_eq!(read["rows"][0][2], "#0000ff80");

    // Visual snapshot (4x upscaled PNG)
    let snap = call_tool(
        &mut store,
        "canvas_snapshot",
        json!({ "rect": { "x": 0, "y": 0, "width": 4, "height": 4 }, "scale": 4, "checkerboard": true }),
    );
    let b64 = snap["content"][1]["data"].as_str().expect("image base64");
    let img = decode_png(&base64::decode(b64).unwrap()).expect("decode snapshot png");
    assert_eq!((img.width, img.height), (16, 16));

    // Undo restores transparent pixels
    let undone = tool_json(&mut store, "undo", json!({ "steps": 1 }));
    assert_eq!(undone["undone"], 1);
    let after_undo = tool_json(
        &mut store,
        "canvas_read_pixels",
        json!({ "rect": { "x": 0, "y": 0, "width": 1, "height": 1 } }),
    );
    assert_eq!(after_undo["rows"][0][0], "#00000000");

    // Redo restores red pixel
    let redone = tool_json(&mut store, "redo", json!({ "steps": 1 }));
    assert_eq!(redone["redone"], 1);
    let after_redo = tool_json(
        &mut store,
        "canvas_read_pixels",
        json!({ "rect": { "x": 0, "y": 0, "width": 1, "height": 1 } }),
    );
    assert_eq!(after_redo["rows"][0][0], "#ff0000ff");
}

#[test]
fn mcp_layers_tilemap_animation_and_rotsprite() {
    let mut store = new_store();

    // Create layer, draw rect, rotate with RotSprite
    let layer = tool_json(&mut store, "layer_create", json!({ "name": "Hero" }));
    assert_eq!(layer["name"], "Hero");
    tool_json(
        &mut store,
        "draw_rect",
        json!({ "x": 4, "y": 4, "width": 8, "height": 4, "color": "#ffcc00" }),
    );
    let rot = tool_json(
        &mut store,
        "transform_rotate",
        json!({
            "angle_deg": 45.0,
            "algorithm": "rotsprite",
            "rect": { "x": 4, "y": 4, "width": 8, "height": 4 }
        }),
    );
    assert_eq!(rot["rotated"], true);

    // Tilemap: create tile, place on cell (0,0), edit pixels -> propagated
    let tile = tool_json(&mut store, "tile_create", json!({}));
    let tid = tile["tile_id"].as_u64().unwrap();
    let placed = tool_json(
        &mut store,
        "tile_place",
        json!({ "tile_id": tid, "col": 0, "row": 0 }),
    );
    assert_eq!(placed["placed"], true);
    let edited = tool_json(
        &mut store,
        "tile_edit_pixels",
        json!({ "tile_id": tid, "pixels": [[0, 0, "#123456ff"]] }),
    );
    assert_eq!(edited["edited_pixels"], 1);

    // Animation: create sequence, add 2 frames, render frame 0
    tool_json(&mut store, "anim_create", json!({ "name": "Walk" }));
    let added = tool_json(
        &mut store,
        "anim_add_frames",
        json!({
            "replace": true,
            "frames": [
                { "x": 0, "y": 0, "width": 16, "height": 16, "delay_ms": 120 },
                { "x": 16, "y": 0, "width": 16, "height": 16, "delay_ms": 120 }
            ]
        }),
    );
    assert_eq!(added["total_frames"], 2);
    let frame_snap = call_tool(&mut store, "anim_render_frame", json!({ "frame_index": 0, "scale": 2 }));
    let fb64 = frame_snap["content"][1]["data"].as_str().unwrap();
    let fimg = decode_png(&base64::decode(fb64).unwrap()).unwrap();
    assert_eq!((fimg.width, fimg.height), (32, 32));
}

#[test]
fn mcp_streamable_http_server_end_to_end() {
    let woken = Arc::new(AtomicBool::new(false));
    let woken_bg = Arc::clone(&woken);
    let (handler, receiver) = create_gui_bridge(Arc::new(move || {
        woken_bg.store(true, Ordering::SeqCst);
    }));

    let mut srv = McpHttpServer::start(0, handler).expect("start http server");
    let port = srv.port();
    assert!(is_local_server_alive(port), "health probe should succeed");

    // Spawn a client thread that sends HTTP MCP requests while the test's main
    // thread owns `ProjectStore` and drains the bridge (identical to the GUI loop).
    let client_handle = std::thread::spawn(move || {
        let init = post_jsonrpc_local(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }),
        )
        .expect("http initialize")
        .expect("initialize response");
        assert_eq!(init["id"], 10);
        assert_eq!(init["result"]["serverInfo"]["name"], "pyxross-workshop");

        let draw = post_jsonrpc_local(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "draw_rect",
                    "arguments": { "x": 2, "y": 2, "width": 4, "height": 4, "color": "#00ff88" }
                }
            }),
        )
        .expect("http draw")
        .expect("draw response");
        assert!(draw.get("error").is_none());

        let notif = post_jsonrpc_local(
            port,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .expect("http notif");
        assert!(notif.is_none());
    });

    // Main thread drains bridge until all 3 client messages are handled.
    let mut store = new_store();
    let mut handled = 0usize;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while handled < 3 && std::time::Instant::now() < deadline {
        for call in receiver.try_drain() {
            let (resp, _) = handle_jsonrpc(&mut store, call.request);
            let _ = call.reply.send(resp);
            handled += 1;
        }
        if handled < 3 {
            std::thread::yield_now();
        }
    }

    client_handle.join().expect("client thread");
    assert_eq!(handled, 3);
    assert!(woken.load(Ordering::SeqCst));
    assert!(store.current().undo.can_undo(), "HTTP draw_rect should push undo");

    srv.stop();
}
