//! End-to-end integration tests for v0.9.8 MCP workflow, inspection,
//! constrained drafting, region copy/mirror, checkpoints, voxel guide,
//! resources, prompts, and `.pyxross` document persistence.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use pyxross::mcp::executor::handle_jsonrpc;
use pyxross::mcp::protocol::ERR_INVALID_PARAMS;
use pyxross::ui::project::ProjectStore;
use serde_json::{json, Value};

fn rpc_ok(store: &mut ProjectStore, method: &str, params: Value) -> (Value, bool) {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let (resp, mutated) = handle_jsonrpc(store, req);
    let resp = resp.expect("expected JSON-RPC response");
    assert!(
        resp.get("error").is_none(),
        "JSON-RPC error on {method}: {resp}"
    );
    (resp["result"].clone(), mutated)
}

fn rpc_err(store: &mut ProjectStore, method: &str, params: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let (resp, mutated) = handle_jsonrpc(store, req);
    let resp = resp.expect("expected JSON-RPC response");
    assert!(!mutated, "errored RPC {method} must not report mutated=true");
    resp.get("error")
        .cloned()
        .unwrap_or_else(|| panic!("expected JSON-RPC error on {method}, got: {resp}"))
}

fn call_tool_raw(store: &mut ProjectStore, name: &str, args: Value) -> (Value, bool) {
    rpc_ok(
        store,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )
}

fn tool_json(store: &mut ProjectStore, name: &str, args: Value) -> Value {
    let (res, _) = call_tool_raw(store, name, args);
    assert_ne!(
        res.get("isError").and_then(|v| v.as_bool()),
        Some(true),
        "tool {name} returned isError=true: {res}"
    );
    let text = res["content"][0]["text"]
        .as_str()
        .expect("expected text content");
    serde_json::from_str(text).expect("expected JSON text")
}

fn tool_err_text(store: &mut ProjectStore, name: &str, args: Value) -> String {
    let (res, mutated) = call_tool_raw(store, name, args);
    assert_eq!(
        res.get("isError").and_then(|v| v.as_bool()),
        Some(true),
        "expected tool {name} to return isError=true, got: {res}"
    );
    assert!(
        !mutated,
        "failed tool {name} should not mark store mutated: {res}"
    );
    res["content"][0]["text"]
        .as_str()
        .expect("expected error text")
        .to_owned()
}

fn read_resource_json(store: &mut ProjectStore, uri: &str) -> Value {
    let (res, mutated) = rpc_ok(store, "resources/read", json!({ "uri": uri }));
    assert!(!mutated);
    let contents = res["contents"]
        .as_array()
        .expect("resources/read must return contents array");
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], uri);
    let text = contents[0]["text"]
        .as_str()
        .expect("expected JSON text resource");
    serde_json::from_str(text).expect("expected valid JSON in resource text")
}

fn layer_bytes_by_name(store: &ProjectStore, layer_name: &str) -> Vec<u8> {
    let layer = store
        .current()
        .layers
        .iter()
        .find(|l| l.name == layer_name)
        .unwrap_or_else(|| panic!("layer '{layer_name}' not found"));
    layer.buffer.as_bytes().to_vec()
}

fn count_opaque_in_rect(
    store: &ProjectStore,
    layer_name: &str,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
) -> usize {
    let layer = store
        .current()
        .layers
        .iter()
        .find(|l| l.name == layer_name)
        .unwrap_or_else(|| panic!("layer '{layer_name}' not found"));
    let mut count = 0usize;
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            if let Some(c) = layer.buffer.get_pixel(x, y) {
                if c.a > 0 {
                    count += 1;
                }
            }
        }
    }
    count
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn mcp_initialize_prompts_and_resources_contract() {
    let mut store = ProjectStore::new();
    let _ = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "ContractSheet",
            "width": 32,
            "height": 16,
            "tile_width": 16,
            "tile_height": 16
        }),
    );

    // 1. initialize contract
    let (init, mutated) = rpc_ok(
        &mut store,
        "initialize",
        json!({ "protocolVersion": "2024-11-05" }),
    );
    assert!(!mutated);
    assert!(
        init["capabilities"]["prompts"].is_object(),
        "capabilities.prompts must exist: {init}"
    );
    let instructions = init["instructions"]
        .as_str()
        .expect("initialize instructions must be string");
    for expected in [
        "REGION = FRAME",
        "draw_ascii_grid",
        "region_ready_check",
        "dress_all_directions",
    ] {
        assert!(
            instructions.contains(expected),
            "initialize instructions missing '{expected}'"
        );
    }

    // 2. tools/list registers all v0.9.8 workflow, vision, and region tools
    let (tools_res, _) = rpc_ok(&mut store, "tools/list", json!({}));
    let tool_names: HashSet<String> = tools_res["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    for expected in [
        "canvas_silhouette_profile",
        "canvas_overlay",
        "canvas_compare",
        "region_copy",
        "region_mirror",
        "palette_symbols_get",
        "palette_symbols_set",
        "landmark_set",
        "landmark_get",
        "landmark_delete",
        "style_guide_set",
        "style_guide_get",
        "anim_consistency_report",
        "region_ready_check",
        "checkpoint_save",
        "checkpoint_list",
        "checkpoint_restore",
        "render_voxel_guide",
    ] {
        assert!(
            tool_names.contains(expected),
            "missing registered MCP tool: {expected}"
        );
    }

    // 3. Seed live project metadata for resources & prompts
    let _ = tool_json(
        &mut store,
        "palette_symbols_set",
        json!({
            "symbols": {
                "o": { "color": "#111111", "label": "outline" },
                "h": { "color": "#cc3344", "label": "hoodie_red" }
            }
        }),
    );
    let _ = tool_json(
        &mut store,
        "style_guide_set",
        json!({
            "light_dir": "top-left",
            "outline_px": 1,
            "outline_rules": "1px dark sel-out",
            "dithering": "none",
            "notes": "keep silhouettes crisp",
            "object_specs": {
                "hoodie": "crimson pullover with front pocket and cream drawstrings"
            },
            "progress": {
                "region": { "col": 0, "row": 0 },
                "status": "ready",
                "ready": true,
                "notes": "anchor view complete"
            }
        }),
    );
    let _ = tool_json(
        &mut store,
        "landmark_set",
        json!({
            "region": { "col": 0, "row": 0 },
            "name": "collar",
            "x": 7,
            "y": 4,
            "note": "neck seam"
        }),
    );

    // 4. resources/list & resources/read
    let (res_list, _) = rpc_ok(&mut store, "resources/list", json!({}));
    let resource_uris: HashSet<String> = res_list["resources"]
        .as_array()
        .expect("resources array")
        .iter()
        .filter_map(|r| r["uri"].as_str().map(str::to_owned))
        .collect();
    for uri in [
        "pyxross://project/current/palette_symbols",
        "pyxross://project/current/style_guide",
        "pyxross://project/current/progress",
    ] {
        assert!(resource_uris.contains(uri), "missing resource URI: {uri}");
    }

    let sym_res = read_resource_json(&mut store, "pyxross://project/current/palette_symbols");
    assert_eq!(sym_res["symbols"]["o"]["hex"], "#111111ff");
    assert_eq!(sym_res["symbols"]["h"]["hex"], "#cc3344ff");
    assert_eq!(sym_res["symbols"]["h"]["label"], "hoodie_red");
    assert_eq!(sym_res["transparent"], ".");
    assert_eq!(sym_res["unknown"], "?");

    let guide_res = read_resource_json(&mut store, "pyxross://project/current/style_guide");
    assert_eq!(guide_res["light_dir"], "top-left");
    assert_eq!(guide_res["outline_px"], 1);
    assert_eq!(
        guide_res["object_specs"]["hoodie"],
        "crimson pullover with front pocket and cream drawstrings"
    );

    let prog_res = read_resource_json(&mut store, "pyxross://project/current/progress");
    assert_eq!(prog_res["progress"]["0,0"]["ready"], true);
    assert_eq!(prog_res["progress"]["0,0"]["status"], "ready");
    assert_eq!(prog_res["landmarks"]["0,0"][0]["name"], "collar");
    assert_eq!(prog_res["landmarks"]["0,0"][0]["x"], 7);
    assert_eq!(prog_res["landmarks"]["0,0"][0]["y"], 4);

    // 5. prompts/list & prompts/get
    let (prompts_res, _) = rpc_ok(&mut store, "prompts/list", json!({}));
    let prompt_names: HashSet<String> = prompts_res["prompts"]
        .as_array()
        .expect("prompts array")
        .iter()
        .filter_map(|p| p["name"].as_str().map(str::to_owned))
        .collect();
    assert!(prompt_names.contains("dress_all_directions"));
    assert!(prompt_names.contains("sprite_direction_loop"));

    let (dress_prompt, _) = rpc_ok(
        &mut store,
        "prompts/get",
        json!({
            "name": "dress_all_directions",
            "arguments": {
                "object": "hoodie",
                "source_region": "0,0",
                "base_layer": "dog",
                "target_layer": "clothes",
                "directions": "4"
            }
        }),
    );
    let dress_text = dress_prompt["messages"][0]["content"]["text"]
        .as_str()
        .expect("dress_all_directions prompt text");
    for snippet in [
        "ContractSheet",
        "`o` = `#111111ff` (outline)",
        "`h` = `#cc3344ff` (hoodie_red)",
        "Light direction: top-left",
        "1px dark sel-out",
        "crimson pullover with front pocket and cream drawstrings",
        "`0,0` (ready)",
        "region_ready_check",
    ] {
        assert!(
            dress_text.contains(snippet),
            "dress_all_directions prompt missing live snippet '{snippet}'"
        );
    }

    let (loop_prompt, _) = rpc_ok(
        &mut store,
        "prompts/get",
        json!({
            "name": "sprite_direction_loop",
            "arguments": {
                "region": "1,0",
                "reference_region": "0,0",
                "base_layer": "dog",
                "target_layer": "clothes"
            }
        }),
    );
    let loop_text = loop_prompt["messages"][0]["content"]["text"]
        .as_str()
        .expect("sprite_direction_loop prompt text");
    for snippet in [
        "1,0",
        "0,0",
        "collar@(7,4)",
        "canvas_inspect_ascii",
        "region_ready_check",
    ] {
        assert!(
            loop_text.contains(snippet),
            "sprite_direction_loop prompt missing snippet '{snippet}'"
        );
    }

    // 6. prompts/get error handling (missing required arg and unknown prompt)
    let missing_arg_err = rpc_err(
        &mut store,
        "prompts/get",
        json!({
            "name": "dress_all_directions",
            "arguments": { "object": "hoodie" }
        }),
    );
    assert_eq!(missing_arg_err["code"], ERR_INVALID_PARAMS);

    let unknown_prompt_err = rpc_err(
        &mut store,
        "prompts/get",
        json!({
            "name": "unknown_prompt_name",
            "arguments": {}
        }),
    );
    assert_eq!(unknown_prompt_err["code"], ERR_INVALID_PARAMS);
}

#[test]
fn mcp_ascii_grid_roundtrip_validation_and_patch_rows() {
    let mut store = ProjectStore::new();
    let _ = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "AsciiRoundtrip",
            "width": 32,
            "height": 16,
            "tile_width": 16,
            "tile_height": 16
        }),
    );

    // 1. Register semantic palette symbols
    let set_res = tool_json(
        &mut store,
        "palette_symbols_set",
        json!({
            "symbols": {
                "o": { "color": "#111111", "label": "outline" },
                "b": { "color": "#3366cc", "label": "blue_base" },
                "B": { "color": "#1e3d80", "label": "blue_shadow" },
                "w": { "color": "#ffffff", "label": "highlight" }
            }
        }),
    );
    assert_eq!(set_res["count"], 4);

    // 2. Reject digit symbol "5" and reserved transparent "."
    let err_digit = tool_err_text(
        &mut store,
        "palette_symbols_set",
        json!({ "symbols": { "5": "#ff0000" } }),
    );
    assert!(
        !err_digit.is_empty(),
        "digit symbol must return non-empty error"
    );
    let err_dot = tool_err_text(
        &mut store,
        "palette_symbols_set",
        json!({ "symbols": { ".": "#00ff00" } }),
    );
    assert!(
        !err_dot.is_empty(),
        "transparent '.' symbol must return non-empty error"
    );

    let sym_get = tool_json(&mut store, "palette_symbols_get", json!({}));
    assert_eq!(sym_get["count"], 4);

    // 3. Draw a 16x16 sprite using spaced + ruled grid + use_project_symbols + strict_size
    let sprite_grid = concat!(
        "    0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5\n",
        "  0 . . . . . . . . . . . . . . . .\n",
        "  1 . . . . . . . . . . . . . . . .\n",
        "  2 . . . . . o o o o o o . . . . .\n",
        "  3 . . . . o w w b b b B o . . . .\n",
        "  4 . . . . o w b b b b B o . . . .\n",
        "  5 . . . . o b b b b B B o . . . .\n",
        "  6 . . . . o b b b b B B o . . . .\n",
        "  7 . . . . o b b b B B B o . . . .\n",
        "  8 . . . . o B B B B B B o . . . .\n",
        "  9 . . . . . o o o o o o . . . . .\n",
        " 10 . . . . . . . . . . . . . . . .\n",
        " 11 . . . . . . . . . . . . . . . .\n",
        " 12 . . . . . . . . . . . . . . . .\n",
        " 13 . . . . . . . . . . . . . . . .\n",
        " 14 . . . . . . . . . . . . . . . .\n",
        " 15 . . . . . . . . . . . . . . . ."
    );
    let draw_res = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "grid": sprite_grid
        }),
    );
    assert_eq!(draw_res["width"], 16);
    assert_eq!(draw_res["height"], 16);
    assert_eq!(draw_res["changed"], true);

    // 4. Inspect back with spaced + rulers + use_project_symbols
    let inspected = tool_json(
        &mut store,
        "canvas_inspect_ascii",
        json!({
            "region": { "col": 0, "row": 0 },
            "spaced": true,
            "rulers": true,
            "use_project_symbols": true
        }),
    );
    assert_eq!(inspected["unmapped_count"], 0);
    let rows_before: Vec<String> = inspected["rows"]
        .as_array()
        .expect("rows array")
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(rows_before.len(), 16);
    assert_eq!(rows_before[3], ". . . . o w w b b b B o . . . .");
    assert_eq!(rows_before[6], ". . . . o b b b b B B o . . . .");

    let grid_out = inspected["grid"].as_str().expect("grid string");
    assert!(
        grid_out.starts_with("    0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5\n"),
        "expected column ruler header, got:\n{grid_out}"
    );
    assert!(grid_out.contains("\n  3 . . . . o w w b b b B o . . . .\n"));
    assert!(grid_out.contains("\n 15 . . . . . . . . . . . . . . . ."));
    for row in &rows_before {
        let tokens: Vec<&str> = row.split(' ').collect();
        assert_eq!(tokens.len(), 16);
        for tok in tokens {
            let ch = tok.chars().next().unwrap();
            assert!(!ch.is_ascii_digit(), "symbol row must not contain digits: {row}");
        }
    }

    // 5. Inspect mask mode returns '#' / '.' silhouette
    let mask = tool_json(
        &mut store,
        "canvas_inspect_ascii",
        json!({
            "region": { "col": 0, "row": 0 },
            "mode": "mask"
        }),
    );
    let mask_rows = mask["rows"].as_array().expect("mask rows");
    assert_eq!(mask_rows.len(), 16);
    assert_eq!(mask_rows[2], ".....######.....");
    assert_eq!(mask_rows[3], "....########....");
    assert_eq!(mask_rows[10], "................");
    for r in mask_rows {
        assert!(r
            .as_str()
            .unwrap()
            .chars()
            .all(|c| c == '#' || c == '.'));
    }

    // 6. Snapshot pixels before testing invalid inputs
    let active_name = store.current().layers.active_layer().name.clone();
    let bytes_before_errors = layer_bytes_by_name(&store, &active_name);

    // Wrong dimensions when strict_size: true -> error, no mutation
    let size_err = tool_err_text(
        &mut store,
        "draw_ascii_grid",
        json!({
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "grid": ". o o .\no b b o"
        }),
    );
    assert!(
        size_err.to_ascii_lowercase().contains("mismatch")
            || size_err.to_ascii_lowercase().contains("expected"),
        "unexpected size error message: {size_err}"
    );
    assert_eq!(layer_bytes_by_name(&store, &active_name), bytes_before_errors);

    // Unknown symbol -> error naming symbol, no mutation
    let sym_err = tool_err_text(
        &mut store,
        "draw_ascii_grid",
        json!({
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "grid": ". o Z .\no b B ."
        }),
    );
    assert!(
        sym_err.contains('Z'),
        "unknown symbol error should mention 'Z', got: {sym_err}"
    );
    assert_eq!(layer_bytes_by_name(&store, &active_name), bytes_before_errors);

    // 7. patch_rows edits only row 6
    let patched_row_6 = ". . . . o w w w w B B o . . . .";
    let patch_res = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "clear_transparent": true,
            "patch_rows": [
                { "y": 6, "row": patched_row_6 }
            ]
        }),
    );
    assert_eq!(patch_res["patched_rows"], 1);
    assert_eq!(patch_res["changed"], true);

    let after_patch = tool_json(
        &mut store,
        "canvas_inspect_ascii",
        json!({
            "region": { "col": 0, "row": 0 },
            "spaced": true,
            "rulers": false,
            "use_project_symbols": true
        }),
    );
    let rows_after: Vec<String> = after_patch["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(rows_after[6], patched_row_6);
    for y in 0..16 {
        if y != 6 {
            assert_eq!(
                rows_after[y], rows_before[y],
                "row {y} should be untouched by patch_rows"
            );
        }
    }
}

#[test]
fn mcp_dog_hoodie_layers_clipping_overhang_ready_check_and_undo() {
    let mut store = ProjectStore::new();
    let _ = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "DogHoodieSheet",
            "width": 64,
            "height": 16,
            "tile_width": 16,
            "tile_height": 16
        }),
    );

    // Rename base layer to "dog" and create separate "clothes" layer
    let base_layer_name = store.current().layers.active_layer().name.clone();
    let _ = tool_json(
        &mut store,
        "layer_rename",
        json!({ "layer_name": base_layer_name, "name": "dog" }),
    );
    let _ = tool_json(
        &mut store,
        "layer_create",
        json!({ "name": "clothes", "activate": true }),
    );

    // Semantic palette symbols for dog + hoodie
    let _ = tool_json(
        &mut store,
        "palette_symbols_set",
        json!({
            "symbols": {
                "d": { "color": "#c48a47", "label": "dog_fur" },
                "D": { "color": "#8f5e2c", "label": "dog_shadow" },
                "h": { "color": "#cc3344", "label": "hoodie_red" },
                "H": { "color": "#7a1c28", "label": "hoodie_dark" },
                "w": { "color": "#f2e8dc", "label": "drawstring" }
            }
        }),
    );

    // Draw dog bodies on "dog" layer in regions (0,0), (1,0), (2,0), and mirror (0,0) -> (3,0)
    let dog_left_grid = concat!(
        "    0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5\n",
        "  0 . . . . . . . . . . . . . . . .\n",
        "  1 . . . . . . . . . . . . . . . .\n",
        "  2 . . . D D D D . . . . . . . . .\n",
        "  3 . . D d d d d D . . . . . . . .\n",
        "  4 . . D d d d d D . . . . . . . .\n",
        "  5 . . . D d d d d D D D D . . . .\n",
        "  6 . . . . D d d d d d d d D . . .\n",
        "  7 . . . . D d d d d d d d D . . .\n",
        "  8 . . . . D d d d d d d d D . . .\n",
        "  9 . . . . D d d d d d d d D . . .\n",
        " 10 . . . . D d d d d d d d D . . .\n",
        " 11 . . . . . D D d . . d D . . . .\n",
        " 12 . . . . . D d D . . D d D . . .\n",
        " 13 . . . . . D D D . . D D D . . .\n",
        " 14 . . . . . . . . . . . . . . . .\n",
        " 15 . . . . . . . . . . . . . . . ."
    );
    let _ = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "layer_name": "dog",
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "grid": dog_left_grid
        }),
    );
    // Region (1,0): slightly shifted dog silhouette (front-left)
    let _ = tool_json(
        &mut store,
        "region_copy",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 1, "row": 0 },
            "src_layer_name": "dog",
            "dst_layer_name": "dog",
            "flip": "none",
            "dx": 1,
            "dy": 0
        }),
    );
    // Region (2,0): front view dog body
    let _ = tool_json(
        &mut store,
        "region_copy",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 2, "row": 0 },
            "src_layer_name": "dog",
            "dst_layer_name": "dog",
            "flip": "none",
            "dx": 0,
            "dy": 0
        }),
    );
    // Region (3,0): exact horizontal mirror of (0,0) on "dog"
    let _ = tool_json(
        &mut store,
        "region_mirror",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 3, "row": 0 },
            "layer_name": "dog",
            "axis": "horizontal"
        }),
    );

    // Snapshot "dog" layer pixels BEFORE any "clothes" editing
    let dog_pixels_before = layer_bytes_by_name(&store, "dog");

    // Inspect "dog" with canvas_silhouette_profile, set landmarks, inspect canvas_overlay
    let profile = tool_json(
        &mut store,
        "canvas_silhouette_profile",
        json!({ "layer_name": "dog", "region": { "col": 0, "row": 0 } }),
    );
    assert_eq!(profile["min_y"], 2);
    assert_eq!(profile["max_y"], 13);
    assert!(profile["max_width"].as_u64().unwrap() >= 9);
    assert!(profile["total_opaque"].as_u64().unwrap() > 40);
    assert!(!profile["summary_lines"].as_array().unwrap().is_empty());

    for (name, x, y) in [("neck", 6, 5), ("shoulder", 7, 6), ("tail_base", 12, 7)] {
        let lm = tool_json(
            &mut store,
            "landmark_set",
            json!({
                "region": { "col": 0, "row": 0 },
                "name": name,
                "x": x,
                "y": y
            }),
        );
        assert_eq!(lm["landmark"]["name"], name);
    }
    let _ = tool_json(
        &mut store,
        "landmark_set",
        json!({ "region": { "col": 0, "row": 0 }, "name": "temp_mark", "x": 1, "y": 1 }),
    );
    let del = tool_json(
        &mut store,
        "landmark_delete",
        json!({ "region": { "col": 0, "row": 0 }, "name": "temp_mark" }),
    );
    assert_eq!(del["removed"], true);

    let lms = tool_json(
        &mut store,
        "landmark_get",
        json!({ "region": { "col": 0, "row": 0 } }),
    );
    assert_eq!(lms["count"], 3);

    let overlay = tool_json(
        &mut store,
        "canvas_overlay",
        json!({
            "region_a": { "col": 0, "row": 0 },
            "layer_a_name": "dog",
            "region_b": { "col": 1, "row": 0 },
            "layer_b_name": "dog"
        }),
    );
    assert!(overlay["both"].as_u64().unwrap() > 0);
    let iou = overlay["iou"].as_f64().unwrap();
    assert!(iou > 0.0 && iou < 1.0, "shifted dog views should have partial IoU, got {iou}");
    assert!(!overlay["grid"].as_str().unwrap().is_empty());

    // Asymmetric hoodie grid on torso x=5..=11, y=6..=10 (strictly inside dog silhouette),
    // plus one deliberate out-of-silhouette pixel at (0,0) to verify clip behavior.
    let hoodie_with_stray = concat!(
        "    0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5\n",
        "  0 h . . . . . . . . . . . . . . .\n",
        "  1 . . . . . . . . . . . . . . . .\n",
        "  2 . . . . . . . . . . . . . . . .\n",
        "  3 . . . . . . . . . . . . . . . .\n",
        "  4 . . . . . . . . . . . . . . . .\n",
        "  5 . . . . . . . . . . . . . . . .\n",
        "  6 . . . . . . H H H H H . . . . .\n",
        "  7 . . . . . H w h h h h H . . . .\n",
        "  8 . . . . . H w h h h h H . . . .\n",
        "  9 . . . . . H h h h h h H . . . .\n",
        " 10 . . . . . . H H H H H . . . . .\n",
        " 11 . . . . . . . . . . . . . . . .\n",
        " 12 . . . . . . . . . . . . . . . .\n",
        " 13 . . . . . . . . . . . . . . . .\n",
        " 14 . . . . . . . . . . . . . . . .\n",
        " 15 . . . . . . . . . . . . . . . ."
    );

    // 1. dry_run: true leaves "clothes" completely empty
    let dry = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "layer_name": "clothes",
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "clip_layer_name": "dog",
            "max_expand_px": 1,
            "dry_run": true,
            "grid": hoodie_with_stray
        }),
    );
    assert_eq!(dry["dry_run"], true);
    assert!(dry["pixels_written"].as_u64().unwrap() > 0);
    assert_eq!(
        count_opaque_in_rect(&store, "clothes", 0, 0, 64, 16),
        0,
        "dry_run must leave clothes layer completely empty"
    );

    // 2. reject_on_clip: true rejects out-of-silhouette pixel without mutating
    let rej_err = tool_err_text(
        &mut store,
        "draw_ascii_grid",
        json!({
            "layer_name": "clothes",
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "clip_layer_name": "dog",
            "max_expand_px": 1,
            "reject_on_clip": true,
            "grid": hoodie_with_stray
        }),
    );
    assert!(!rej_err.is_empty());
    assert_eq!(
        count_opaque_in_rect(&store, "clothes", 0, 0, 64, 16),
        0,
        "reject_on_clip must not write any pixels"
    );

    // 3. Draw hoodie onto "clothes" with clip_layer_name="dog", max_expand_px=1
    let clipped_draw = tool_json(
        &mut store,
        "draw_ascii_grid",
        json!({
            "layer_name": "clothes",
            "region": { "col": 0, "row": 0 },
            "use_project_symbols": true,
            "strict_size": true,
            "clip_layer_name": "dog",
            "max_expand_px": 1,
            "grid": hoodie_with_stray
        }),
    );
    assert_eq!(clipped_draw["pixels_written"], 31);
    assert_eq!(clipped_draw["clipped_pixels"], 1);
    assert_eq!(
        count_opaque_in_rect(&store, "clothes", 0, 0, 1, 1),
        0,
        "stray pixel at (0,0) must have been clipped"
    );

    // 4. Intentionally draw an overhanging pixel outside dog silhouette (without clip)
    let _ = tool_json(
        &mut store,
        "draw_pixels",
        json!({
            "layer_name": "clothes",
            "pixels": [[1, 1, "#cc3344"]]
        }),
    );
    let check_fail = tool_json(
        &mut store,
        "region_ready_check",
        json!({
            "layer_name": "clothes",
            "region": { "col": 0, "row": 0 },
            "reference_layer_name": "dog",
            "max_expand_px": 0,
            "allowed_palette": "symbols"
        }),
    );
    assert_eq!(check_fail["ready"], false);
    let blocking = check_fail["blocking_issues"].as_array().unwrap();
    assert!(
        blocking.iter().any(|b| {
            b.as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("overhang")
        }),
        "expected overhang in blocking_issues, got: {blocking:?}"
    );
    assert!(check_fail["layer_fit"]["overhang_pixels"].as_u64().unwrap() >= 1);

    // 5. Fix overhang via undo -> re-run region_ready_check -> ready == true & progress recorded
    let _ = tool_json(&mut store, "undo", json!({ "steps": 1 }));
    let check_pass = tool_json(
        &mut store,
        "region_ready_check",
        json!({
            "layer_name": "clothes",
            "region": { "col": 0, "row": 0 },
            "reference_layer_name": "dog",
            "max_expand_px": 0,
            "allowed_palette": "symbols"
        }),
    );
    assert_eq!(
        check_pass["ready"], true,
        "expected region_ready_check to pass after overhang fix: {check_pass}"
    );
    assert!(check_pass["blocking_issues"].as_array().unwrap().is_empty());
    assert_eq!(check_pass["progress_recorded"], true);

    let progress_res = read_resource_json(&mut store, "pyxross://project/current/progress");
    assert_eq!(progress_res["progress"]["0,0"]["ready"], true);
    assert_eq!(progress_res["progress"]["0,0"]["status"], "ready");

    // 6. Assert "dog" layer is 100% bit-for-bit unchanged
    assert_eq!(
        layer_bytes_by_name(&store, "dog"),
        dog_pixels_before,
        "dog layer pixels must remain bit-for-bit unchanged"
    );

    // 7. Mirror (0,0) -> (3,0) and copy (0,0) -> (1,0) & (2,0) on "clothes"
    let mirror_res = tool_json(
        &mut store,
        "region_mirror",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 3, "row": 0 },
            "layer_name": "clothes",
            "axis": "horizontal"
        }),
    );
    assert_eq!(mirror_res["axis"], "horizontal");
    assert_eq!(mirror_res["changed"], true);

    let copy_res = tool_json(
        &mut store,
        "region_copy",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 1, "row": 0 },
            "src_layer_name": "clothes",
            "dst_layer_name": "clothes",
            "flip": "none",
            "dx": 0,
            "dy": 0
        }),
    );
    assert_eq!(copy_res["pixels_written"], 31);
    assert_eq!(copy_res["changed"], true);

    let _ = tool_json(
        &mut store,
        "region_copy",
        json!({
            "src_region": { "col": 0, "row": 0 },
            "dst_region": { "col": 2, "row": 0 },
            "src_layer_name": "clothes",
            "dst_layer_name": "clothes",
            "flip": "none",
            "dx": 0,
            "dy": 0
        }),
    );

    // 8. anim_consistency_report with mirror_pairs: [[0, 3]] & mirror_exact_required: true
    let report_ok = tool_json(
        &mut store,
        "anim_consistency_report",
        json!({
            "layer_name": "clothes",
            "regions": [
                { "col": 0, "row": 0 },
                { "col": 1, "row": 0 },
                { "col": 2, "row": 0 },
                { "col": 3, "row": 0 }
            ],
            "mirror_pairs": [[0, 3]],
            "mirror_exact_required": true
        }),
    );
    assert_eq!(report_ok["passed"], true);
    assert_eq!(report_ok["mirror_checks"][0]["passed_exact"], true);
    let exact_ratio = report_ok["mirror_checks"][0]["exact_mirror_ratio"]
        .as_f64()
        .unwrap();
    assert!(
        (exact_ratio - 1.0).abs() < 1e-6,
        "expected exact_mirror_ratio == 1.0, got {exact_ratio}"
    );

    // 9. Break symmetry on (3,0) by 1 pixel -> passed_exact == false
    let _ = tool_json(
        &mut store,
        "draw_pixels",
        json!({
            "layer_name": "clothes",
            "pixels": [[49, 1, "#cc3344"]]
        }),
    );
    let report_broken = tool_json(
        &mut store,
        "anim_consistency_report",
        json!({
            "layer_name": "clothes",
            "regions": [
                { "col": 0, "row": 0 },
                { "col": 1, "row": 0 },
                { "col": 2, "row": 0 },
                { "col": 3, "row": 0 }
            ],
            "mirror_pairs": [[0, 3]],
            "mirror_exact_required": true
        }),
    );
    assert_eq!(report_broken["mirror_checks"][0]["passed_exact"], false);
    assert_eq!(report_broken["passed"], false);

    // Undo the symmetry break
    let _ = tool_json(&mut store, "undo", json!({ "steps": 1 }));

    // 10. canvas_compare between (0,0) and (1,0) (identical copies) and (0,0) vs (3,0) (mirrored)
    let cmp_same = tool_json(
        &mut store,
        "canvas_compare",
        json!({
            "region_a": { "col": 0, "row": 0 },
            "layer_a_name": "clothes",
            "region_b": { "col": 1, "row": 0 },
            "layer_b_name": "clothes"
        }),
    );
    assert_eq!(cmp_same["total_pixels"], 256);
    assert_eq!(cmp_same["differing_pixels"], 0);
    assert_eq!(cmp_same["color_diffs"], 0);
    assert_eq!(cmp_same["alpha_diffs"], 0);
    assert!((cmp_same["silhouette_iou"].as_f64().unwrap() - 1.0).abs() < 1e-6);

    let cmp_mirrored = tool_json(
        &mut store,
        "canvas_compare",
        json!({
            "region_a": { "col": 0, "row": 0 },
            "layer_a_name": "clothes",
            "region_b": { "col": 3, "row": 0 },
            "layer_b_name": "clothes"
        }),
    );
    assert!(cmp_mirrored["differing_pixels"].as_u64().unwrap() > 0);

    // 11. checkpoint_save / list / restore + undo of restore + undo of layer_create
    let clothes_variant_a = layer_bytes_by_name(&store, "clothes");
    let cp_a = tool_json(&mut store, "checkpoint_save", json!({ "name": "variant_a" }));
    assert_eq!(cp_a["name"], "variant_a");
    assert_eq!(cp_a["overwritten"], false);

    // Modify "clothes"
    let _ = tool_json(
        &mut store,
        "draw_pixels",
        json!({
            "layer_name": "clothes",
            "pixels": [[8, 8, "#f2e8dc"], [9, 8, "#f2e8dc"]]
        }),
    );
    let clothes_variant_b = layer_bytes_by_name(&store, "clothes");
    assert_ne!(clothes_variant_a, clothes_variant_b);

    let cp_b = tool_json(&mut store, "checkpoint_save", json!({ "name": "variant_b" }));
    assert_eq!(cp_b["name"], "variant_b");
    assert_eq!(cp_b["total_checkpoints"], 2);

    let cp_list = tool_json(&mut store, "checkpoint_list", json!({}));
    assert_eq!(cp_list["count"], 2);

    let restored = tool_json(
        &mut store,
        "checkpoint_restore",
        json!({ "name": "variant_a" }),
    );
    assert_eq!(restored["restored"], "variant_a");
    assert_eq!(restored["undoable"], true);
    assert_eq!(layer_bytes_by_name(&store, "clothes"), clothes_variant_a);

    // Undo reverses checkpoint_restore back to variant_b
    let _ = tool_json(&mut store, "undo", json!({ "steps": 1 }));
    assert_eq!(layer_bytes_by_name(&store, "clothes"), clothes_variant_b);

    // Undo reverses layer_create
    let layer_count_before = store.current().layers.len();
    let _ = tool_json(
        &mut store,
        "layer_create",
        json!({ "name": "scarf_temp", "activate": true }),
    );
    assert_eq!(store.current().layers.len(), layer_count_before + 1);
    assert!(store.current().layers.iter().any(|l| l.name == "scarf_temp"));

    let _ = tool_json(&mut store, "undo", json!({ "steps": 1 }));
    assert_eq!(store.current().layers.len(), layer_count_before);
    assert!(!store.current().layers.iter().any(|l| l.name == "scarf_temp"));

    // Final bit-for-bit verification of "dog" layer
    assert_eq!(
        layer_bytes_by_name(&store, "dog"),
        dog_pixels_before,
        "dog layer must remain bit-for-bit unchanged after entire workflow"
    );
}

#[test]
fn mcp_voxel_guide_and_document_persistence_roundtrip() {
    let mut store = ProjectStore::new();
    let _ = tool_json(
        &mut store,
        "project_new",
        json!({
            "name": "VoxelPersist",
            "width": 48,
            "height": 16,
            "tile_width": 16,
            "tile_height": 16
        }),
    );

    // Seed metadata that must survive on-disk .pyxross round-trip
    let _ = tool_json(
        &mut store,
        "palette_symbols_set",
        json!({
            "symbols": {
                "d": { "color": "#c48a47", "label": "dog_fur" },
                "h": { "color": "#cc3344", "label": "hoodie_red" },
                "n": { "color": "#222222", "label": "nose" }
            }
        }),
    );
    let _ = tool_json(
        &mut store,
        "landmark_set",
        json!({
            "region": { "col": 0, "row": 0 },
            "name": "snout_tip",
            "x": 8,
            "y": 5,
            "note": "front muzzle"
        }),
    );
    let _ = tool_json(
        &mut store,
        "style_guide_set",
        json!({
            "light_dir": "top-left",
            "outline_px": 1,
            "outline_rules": "clean 1px outer contour",
            "dithering": "none",
            "notes": "voxel massing guide",
            "object_specs": {
                "hoodie": "red hoodie with hood folded behind neck"
            },
            "progress": {
                "region": { "col": 0, "row": 0 },
                "status": "ready",
                "ready": true,
                "notes": "front view verified"
            }
        }),
    );

    // Asymmetric dog + hoodie voxel model (longer along Z than X so front != right)
    let voxel_model = json!({
        "size": [12, 12, 12],
        "primitives": [
            { "kind": "box", "min": [4.0, 3.0, 2.0], "max": [8.0, 7.0, 9.0], "sym": "h" },
            { "kind": "box", "min": [4.5, 6.0, 7.5], "max": [7.5, 9.5, 11.0], "sym": "d" },
            { "kind": "voxel", "x": 6, "y": 8, "z": 11, "sym": "n" },
            { "kind": "box", "min": [5.0, 5.0, 0.5], "max": [7.0, 7.0, 2.5], "sym": "d" },
            { "kind": "box", "min": [4.0, 0.5, 7.0], "max": [5.5, 3.5, 8.5], "sym": "d" },
            { "kind": "box", "min": [6.5, 0.5, 7.0], "max": [8.0, 3.5, 8.5], "sym": "d" },
            { "kind": "box", "min": [4.0, 0.5, 2.5], "max": [5.5, 3.5, 4.0], "sym": "d" },
            { "kind": "box", "min": [6.5, 0.5, 2.5], "max": [8.0, 3.5, 4.0], "sym": "d" }
        ]
    });

    let front = tool_json(
        &mut store,
        "render_voxel_guide",
        json!({
            "model": voxel_model,
            "direction": "front",
            "pitch_deg": 10.0,
            "region": { "col": 0, "row": 0 },
            "spaced": true,
            "rulers": true
        }),
    );
    let right = tool_json(
        &mut store,
        "render_voxel_guide",
        json!({
            "model": voxel_model,
            "direction": "right",
            "pitch_deg": 10.0,
            "region": { "col": 1, "row": 0 },
            "spaced": true,
            "rulers": true,
            "stamp_layer_name": "Voxel Guide"
        }),
    );
    let back = tool_json(
        &mut store,
        "render_voxel_guide",
        json!({
            "model": voxel_model,
            "direction": "back",
            "pitch_deg": 10.0,
            "region": { "col": 2, "row": 0 },
            "spaced": true,
            "rulers": true
        }),
    );

    for (label, view) in [("front", &front), ("right", &right), ("back", &back)] {
        assert_eq!(view["width"], 16, "{label} width");
        assert_eq!(view["height"], 16, "{label} height");
        assert!(
            view["filled_pixels"].as_u64().unwrap() > 0,
            "{label} must have filled pixels"
        );
        let grid = view["ascii_grid"].as_str().expect("ascii_grid string");
        assert!(
            grid.starts_with("    0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5\n"),
            "{label} ascii_grid must include column rulers"
        );
        assert!(
            grid.contains("\n  0 "),
            "{label} ascii_grid must include row rulers"
        );
    }

    // Front and right projections must be distinct
    assert_ne!(
        front["ascii_grid"].as_str().unwrap(),
        right["ascii_grid"].as_str().unwrap(),
        "front and right voxel projections must differ"
    );

    // Verify "Voxel Guide" layer was stamped cleanly in region (1,0)
    assert_eq!(right["stamped_layer"]["layer_name"], "Voxel Guide");
    assert_eq!(right["stamped_layer"]["created"], true);
    let written = right["stamped_layer"]["pixels_written"].as_u64().unwrap() as usize;
    assert!(written > 0);
    assert_eq!(
        count_opaque_in_rect(&store, "Voxel Guide", 16, 0, 16, 16),
        written
    );
    assert_eq!(
        count_opaque_in_rect(&store, "Voxel Guide", 0, 0, 16, 16),
        0,
        "stamping region (1,0) must not touch region (0,0)"
    );

    // Single undo cleanly removes the newly created Voxel Guide layer, and redo restores it
    let _ = tool_json(&mut store, "undo", json!({ "steps": 1 }));
    assert!(
        store
            .current()
            .layers
            .iter()
            .all(|l| l.name != "Voxel Guide"),
        "single undo must remove newly created Voxel Guide layer"
    );
    let _ = tool_json(&mut store, "redo", json!({ "steps": 1 }));
    assert_eq!(
        count_opaque_in_rect(&store, "Voxel Guide", 16, 0, 16, 16),
        written,
        "redo must restore stamped Voxel Guide layer and pixels"
    );

    // Save project to temp .pyxross file and reload in a fresh ProjectStore
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp_path = std::env::temp_dir().join(format!(
        "pyxross_mcp_workflow_roundtrip_{}_{}.pyxross",
        std::process::id(),
        nonce
    ));
    let _guard = TempFileGuard(temp_path.clone());
    let temp_path_str = temp_path.to_string_lossy().into_owned();

    let _ = tool_json(
        &mut store,
        "project_save",
        json!({ "path": temp_path_str }),
    );
    assert!(temp_path.exists(), "saved .pyxross file must exist on disk");

    // Open from disk into a brand-new ProjectStore so no in-memory state can leak across
    let mut reloaded = ProjectStore::new();
    let _ = tool_json(
        &mut reloaded,
        "project_open",
        json!({ "path": temp_path_str }),
    );

    // Verify palette_symbols survived round-trip
    let syms = tool_json(&mut reloaded, "palette_symbols_get", json!({}));
    assert_eq!(syms["count"], 3);
    assert_eq!(syms["symbols"]["d"]["hex"], "#c48a47ff");
    assert_eq!(syms["symbols"]["d"]["label"], "dog_fur");
    assert_eq!(syms["symbols"]["h"]["hex"], "#cc3344ff");
    assert_eq!(syms["symbols"]["n"]["hex"], "#222222ff");

    // Verify landmarks survived round-trip
    let lms = tool_json(
        &mut reloaded,
        "landmark_get",
        json!({ "region": { "col": 0, "row": 0 } }),
    );
    assert_eq!(lms["count"], 1);
    assert_eq!(lms["landmarks"][0]["name"], "snout_tip");
    assert_eq!(lms["landmarks"][0]["x"], 8);
    assert_eq!(lms["landmarks"][0]["y"], 5);
    assert_eq!(lms["landmarks"][0]["note"], "front muzzle");

    // Verify style_guide & progress survived round-trip
    let sg = tool_json(&mut reloaded, "style_guide_get", json!({}));
    assert_eq!(sg["style_guide"]["light_dir"], "top-left");
    assert_eq!(sg["style_guide"]["outline_px"], 1);
    assert_eq!(sg["style_guide"]["outline_rules"], "clean 1px outer contour");
    assert_eq!(sg["style_guide"]["dithering"], "none");
    assert_eq!(sg["style_guide"]["notes"], "voxel massing guide");
    assert_eq!(
        sg["style_guide"]["object_specs"]["hoodie"],
        "red hoodie with hood folded behind neck"
    );
    assert_eq!(sg["progress"]["0,0"]["ready"], true);
    assert_eq!(sg["progress"]["0,0"]["status"], "ready");
    assert_eq!(sg["progress"]["0,0"]["notes"], "front view verified");

    // Also verify via MCP progress resource after reload
    let prog_res = read_resource_json(&mut reloaded, "pyxross://project/current/progress");
    assert_eq!(prog_res["progress"]["0,0"]["ready"], true);
    assert_eq!(prog_res["landmarks"]["0,0"][0]["name"], "snout_tip");
}
