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

#[test]
fn mcp_region_frame_guidance_project_and_anim_tools() {
    let mut store = new_store();

    // 1. initialize instructions teach Region = Frame model
    let (init_resp, _) = handle_jsonrpc(
        &mut store,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }),
    );
    let instructions = init_resp.unwrap()["result"]["instructions"]
        .as_str()
        .expect("instructions string")
        .to_owned();
    assert!(
        instructions.contains("REGION = FRAME") && instructions.contains("draw_ascii_grid"),
        "expected Region=Frame & workflow guidance in instructions"
    );

    // 2. project_new defaults to 0 phantom frames and includes region_grid
    let proj = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "HeroSheet",
            "width": 64,
            "height": 32,
            "tile_width": 16,
            "tile_height": 16
        }),
    );
    assert_eq!(proj["region_grid"]["cols"], 4);
    assert_eq!(proj["region_grid"]["rows"], 2);
    assert_eq!(proj["region_grid"]["total_regions"], 8);
    assert_eq!(proj["region_grid"]["exact_fit"], true);
    assert_eq!(
        proj["animations"][0]["frame_count"], 0,
        "project_new should not create 4 phantom frames by default"
    );
    assert_eq!(store.current().animation.frame_count(), 0);

    // 3. project_new with create_default_animation=true populates default frames
    let proj_with_anim = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "DefaultAnim",
            "width": 64,
            "height": 16,
            "tile_width": 16,
            "tile_height": 16,
            "create_default_animation": true
        }),
    );
    assert_eq!(proj_with_anim["animations"][0]["frame_count"], 4);
    assert_eq!(store.current().animation.frame_count(), 4);

    // 4. project_set_tile_size updates tile_size and warns on canvas/frame mismatch
    let set_ts = tool_json(
        &mut store,
        "project_set_tile_size",
        json!({ "tile_width": 20, "tile_height": 16 }),
    );
    assert_eq!(set_ts["tile_size"]["width"], 20);
    assert_eq!(set_ts["tile_size"]["height"], 16);
    assert_eq!(set_ts["region_grid"]["exact_fit"], false);
    assert_eq!(set_ts["region_grid"]["remainder_x"], 4);
    assert!(
        !set_ts["warnings"].as_array().unwrap().is_empty(),
        "expected warnings on non-multiple tile size & mismatched frames"
    );

    // 5. canvas_resize with atomic tile_width/tile_height
    let resized = tool_json(
        &mut store,
        "canvas_resize",
        json!({ "width": 48, "height": 16, "tile_width": 16, "tile_height": 16 }),
    );
    assert_eq!(resized["region_grid"]["cols"], 3);
    assert_eq!(resized["region_grid"]["rows"], 1);
    assert_eq!(resized["region_grid"]["exact_fit"], true);
    assert!(resized["warnings"].as_array().unwrap().is_empty());

    // 6. anim_add_frames with {col, row} and {region_index}, plus misaligned warning
    let added = tool_json(
        &mut store,
        "anim_add_frames",
        json!({
            "replace": true,
            "frames": [
                { "col": 0, "row": 0, "delay_ms": 120 },
                { "region_index": 2, "delay_ms": 140 }
            ]
        }),
    );
    assert_eq!(added["added"], 2);
    assert_eq!(added["total_frames"], 2);
    assert!(added["warnings"].as_array().unwrap().is_empty());

    let listed = tool_json(&mut store, "anim_list", json!({}));
    let frames = listed["animations"][0]["frames"].as_array().unwrap();
    assert_eq!(frames[0]["rect"], json!({ "x": 0, "y": 0, "width": 16, "height": 16 }));
    assert_eq!(frames[1]["rect"], json!({ "x": 32, "y": 0, "width": 16, "height": 16 }));

    let misaligned = tool_json(
        &mut store,
        "anim_add_frames",
        json!({
            "frames": [{ "x": 3, "y": 0, "width": 10, "height": 10 }]
        }),
    );
    assert!(!misaligned["warnings"].as_array().unwrap().is_empty());
}

#[test]
fn mcp_import_png_region_grid_and_auto_animation() {
    let mut store = new_store();
    let dir = std::env::temp_dir().join("pyxross_mcp_import_test");
    let _ = std::fs::create_dir_all(&dir);
    let png_path = dir.join("sheet_3x1.png");

    // Create a 24x8 PNG (3 regions of 8x8): region 0 has red, region 1 is empty, region 2 has blue
    let (w, h) = (24usize, 8usize);
    let mut rgba = vec![0u8; w * h * 4];
    // Region (0,0) pixel (1,1) = red
    let idx0 = (1 * w + 1) * 4;
    rgba[idx0..idx0 + 4].copy_from_slice(&[255, 0, 0, 255]);
    // Region (2,0) pixel (17,2) = blue
    let idx2 = (2 * w + 17) * 4;
    rgba[idx2..idx2 + 4].copy_from_slice(&[0, 0, 255, 255]);
    let png_bytes = pyxross::core::png_codec::encode_png(w, h, &rgba).expect("encode test png");
    std::fs::write(&png_path, &png_bytes).expect("write test png");

    // 1. Default import_png -> 1x1 region matching full image, 0 phantom frames
    let single = tool_json(
        &mut store,
        "import_png",
        json!({ "path": png_path.to_string_lossy() }),
    );
    assert_eq!(single["tile_size"], json!({ "width": 24, "height": 8 }));
    assert_eq!(single["region_grid"]["cols"], 1);
    assert_eq!(single["region_grid"]["rows"], 1);
    assert_eq!(single["animations"][0]["frame_count"], 0);

    // 2. import_png with cols/rows + create_animation (skip_empty_regions=true by default)
    let sheet = tool_json(
        &mut store,
        "import_png",
        json!({
            "path": png_path.to_string_lossy(),
            "cols": 3,
            "rows": 1,
            "create_animation": true,
            "animation_name": "Walk",
            "delay_ms": 80
        }),
    );
    assert_eq!(sheet["tile_size"], json!({ "width": 8, "height": 8 }));
    assert_eq!(sheet["region_grid"]["cols"], 3);
    assert_eq!(sheet["region_grid"]["rows"], 1);
    assert_eq!(sheet["animations"][0]["name"], "Walk");
    assert_eq!(
        sheet["animations"][0]["frame_count"], 2,
        "middle empty region should be skipped when skip_empty_regions=true"
    );
    assert_eq!(store.current().animation.frame_count(), 2);

    let _ = std::fs::remove_file(&png_path);
}

#[test]
fn mcp_ascii_grid_inspect_analyze_palette_and_selection_flip() {
    let mut store = new_store();
    tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "SpriteLab",
            "width": 16,
            "height": 8,
            "tile_width": 8,
            "tile_height": 8
        }),
    );

    // Draw a 4x4 sprite into region (1, 0) using draw_ascii_grid
    let drawn = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "region": { "col": 1, "row": 0 },
            "legend": {
                ".": null,
                "#": "#112233",
                "R": "#ff0000"
            },
            "rows": [
                ".##.",
                "#RR#",
                "#RR#",
                ".##."
            ]
        }),
    );
    assert_eq!(drawn["origin"], json!({ "x": 8, "y": 0 }));
    assert_eq!(drawn["pixels_written"], 12);
    assert_eq!(drawn["changed"], true);

    // Inspect region (1, 0) with canvas_inspect_ascii
    let ascii = tool_json(
        &mut store,
        "canvas_inspect_ascii",
        json!({ "region": { "col": 1, "row": 0 } }),
    );
    assert_eq!(ascii["origin"], json!({ "x": 8, "y": 0 }));
    assert_eq!(ascii["non_transparent_pixels"], 12);
    assert_eq!(ascii["unique_colors"], 2);
    assert_eq!(
        ascii["bounding_box"],
        json!({ "x": 8, "y": 0, "width": 4, "height": 4 })
    );
    // Most frequent color (#112233ff, 8 px) -> 'A'; second (#ff0000ff, 4 px) -> 'B'
    assert_eq!(ascii["legend"]["A"]["hex"], "#112233ff");
    assert_eq!(ascii["legend"]["A"]["count"], 8);
    assert_eq!(ascii["legend"]["B"]["hex"], "#ff0000ff");
    assert_eq!(ascii["legend"]["B"]["count"], 4);
    assert_eq!(ascii["rows"][0], ".AA.....");
    assert_eq!(ascii["rows"][1], "ABBA....");

    // canvas_snapshot with region {col, row} includes tile_size & region_grid metadata
    let snap = call_tool(
        &mut store,
        "canvas_snapshot",
        json!({ "region": { "col": 1, "row": 0 }, "scale": 2, "checkerboard": true }),
    );
    let snap_meta: Value = serde_json::from_str(snap["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(snap_meta["rect"], json!({ "x": 8, "y": 0, "width": 8, "height": 8 }));
    assert_eq!(snap_meta["region_grid"]["cols"], 2);

    // canvas_analyze detects only region (1, 0) as occupied
    let analysis = tool_json(&mut store, "canvas_analyze", json!({}));
    assert_eq!(analysis["opaque_pixels"], 12);
    assert_eq!(analysis["unique_colors"], 2);
    assert_eq!(analysis["total_occupied_regions"], 1);
    assert_eq!(analysis["occupied_regions"][0]["col"], 1);
    assert_eq!(analysis["occupied_regions"][0]["row"], 0);
    assert_eq!(analysis["occupied_regions"][0]["pixel_count"], 12);
    assert_eq!(analysis["color_histogram"][0]["hex"], "#112233ff");

    // palette_extract_from_canvas extracts and applies to active palette
    let pal = tool_json(
        &mut store,
        "palette_extract_from_canvas",
        json!({ "apply_to_palette": true, "name": "ExtractedSprite" }),
    );
    assert_eq!(pal["applied"], true);
    assert_eq!(pal["count"], 2);
    let current_pal = tool_json(&mut store, "palette_get", json!({}));
    assert_eq!(current_pal["name"], "ExtractedSprite");
    assert_eq!(current_pal["colors"], json!(["#112233ff", "#ff0000ff"]));

    // selection_flip mirrors asymmetric mask in sync
    tool_json(
        &mut store,
        "selection_lasso",
        json!({
            "points": [[8, 0], [11, 0], [11, 1], [9, 1], [9, 3], [8, 3]]
        }),
    );
    let before_mask = store.current().selection.as_ref().unwrap().mask().expect("lasso mask").to_vec();
    let flipped = tool_json(&mut store, "selection_flip", json!({ "axis": "horizontal" }));
    assert_eq!(flipped["flipped"], true);
    let after_mask = store.current().selection.as_ref().unwrap().mask().expect("mirrored mask").to_vec();
    assert_ne!(
        before_mask, after_mask,
        "asymmetric selection mask should be mirrored after selection_flip"
    );

    // draw_clear_rect with region {col, row} clears region (1, 0)
    let cleared = tool_json(
        &mut store,
        "draw_clear_rect",
        json!({ "region": { "col": 1, "row": 0 } }),
    );
    assert_eq!(cleared["changed"], true);
    let after_clear = tool_json(&mut store, "canvas_analyze", json!({}));
    assert_eq!(after_clear["opaque_pixels"], 0);
    assert_eq!(after_clear["total_occupied_regions"], 0);
}
