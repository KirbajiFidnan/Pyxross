//! End-to-end integration tests for v0.9.7 AI Pixel-Art CAD, Perception,
//! 2.5D Shading, Linter, Component/Warp, and Declarative Sprite Compiler MCP tools.

use std::collections::HashSet;

use pyxross::core::png_codec::decode_png;
use pyxross::mcp::base64;
use pyxross::mcp::executor::handle_jsonrpc;
use pyxross::ui::project::ProjectStore;
use serde_json::{json, Value};

fn new_store(w: usize, h: usize) -> ProjectStore {
    let mut s = ProjectStore::default();
    let _ = s.new_project("AssistTest", w, h);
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
fn mcp_registers_all_ten_assist_tools() {
    let mut store = new_store(32, 32);
    let (tools_resp, _) = handle_jsonrpc(
        &mut store,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let tools = tools_resp.unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    let names: HashSet<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();

    for expected in [
        "canvas_perceive",
        "canvas_diagnostic_snapshot",
        "canvas_lint",
        "canvas_autofix",
        "palette_synthesize_ramp",
        "draw_construct",
        "draw_auto_outline",
        "draw_auto_shade",
        "edit_component_or_warp",
        "compile_sprite",
    ] {
        assert!(names.contains(expected), "missing MCP tool: {expected}");
    }
}

#[test]
fn mcp_compile_sprite_multilayer_undo_redo_and_diagnostic_snapshot() {
    let mut store = new_store(64, 64);
    let initial_layer_count = store.current().layers.len();

    // Compile a 64x64 multi-layer armored knight sprite with cape (Drape),
    // torso & limbs (CylinderVertical + Metal/Cloth), helmet (Dome + Metal),
    // sword (FlatBevel + Metal), inter-layer AO, sel-out outlines, and eye/gem details.
    let compiled = tool_json(
        &mut store,
        "compile_sprite",
        json!({
            "light_dir": [-0.55, -0.55, 0.63],
            "autofix": true,
            "run_lint": true,
            "palettes": {
                "steel": { "base": "#6b8299", "steps": 5 },
                "cape": { "base": "#a82c38", "steps": 5 },
                "gold": { "base": "#d9a738", "steps": 4 },
                "leather": { "base": "#6e4730", "steps": 4 },
                "blade": { "base": "#9bb3c7", "steps": 5 }
            },
            "parts": [
                {
                    "name": "cape",
                    "layer": "Cape",
                    "shapes": [
                        {
                            "type": "curve",
                            "points": [[22.0, 26.0], [42.0, 26.0], [47.0, 52.0], [32.0, 55.0], [17.0, 52.0]],
                            "closed": true,
                            "filled": true
                        }
                    ],
                    "shading": {
                        "palette": "cape",
                        "profile": "drape",
                        "folds": 3.0,
                        "amplitude": 0.45,
                        "material": "cloth",
                        "dither": "bayer2x2"
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "selout": true
                    }
                },
                {
                    "name": "legs",
                    "layer": "Legs",
                    "shapes": [
                        { "type": "capsule", "x0": 27.0, "y0": 42.0, "r0": 3.2, "x1": 26.0, "y1": 56.0, "r1": 2.8 },
                        { "type": "capsule", "x0": 37.0, "y0": 42.0, "r0": 3.2, "x1": 38.0, "y1": 56.0, "r1": 2.8 }
                    ],
                    "shading": {
                        "palette": "steel",
                        "profile": "cylinder_v",
                        "material": "metal",
                        "dither": "none"
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "selout": true
                    }
                },
                {
                    "name": "torso",
                    "layer": "Torso",
                    "casts_shadow_on": ["cape", "legs"],
                    "shapes": [
                        {
                            "type": "sdf_boolean",
                            "nodes": [
                                { "op": "union", "shape": "rounded_box", "cx": 32.0, "cy": 34.0, "hx": 8.0, "hy": 9.0, "r": 3.0 },
                                { "op": "smooth_union", "k": 2.0, "shape": "ellipse", "cx": 23.0, "cy": 28.0, "rx": 4.0, "ry": 3.5 },
                                { "op": "smooth_union", "k": 2.0, "shape": "ellipse", "cx": 41.0, "cy": 28.0, "rx": 4.0, "ry": 3.5 }
                            ]
                        }
                    ],
                    "shading": {
                        "palette": "steel",
                        "profile": "cylinder_v",
                        "material": "metal",
                        "dither": "bayer2x2"
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "selout": true,
                        "seam_against": ["cape"]
                    },
                    "details": [
                        { "type": "rect", "x": 25, "y": 39, "width": 14, "height": 2, "color": "#5a3924", "alpha_lock": true },
                        { "type": "rect", "x": 31, "y": 39, "width": 2, "height": 2, "color": "#f2cb57", "alpha_lock": true }
                    ]
                },
                {
                    "name": "helmet",
                    "layer": "Helmet",
                    "casts_shadow_on": ["torso", "cape"],
                    "shapes": [
                        {
                            "type": "sdf_boolean",
                            "nodes": [
                                { "op": "union", "shape": "ellipse", "cx": 32.0, "cy": 17.0, "rx": 7.5, "ry": 7.5 },
                                { "op": "smooth_union", "k": 1.5, "shape": "capsule", "x0": 32.0, "y0": 9.0, "r0": 2.2, "x1": 36.0, "y1": 7.0, "r1": 1.4 }
                            ]
                        }
                    ],
                    "shading": {
                        "palette": "steel",
                        "profile": "dome",
                        "material": "metal",
                        "dither": "none"
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "selout": true,
                        "seam_against": ["torso"]
                    },
                    "details": [
                        { "type": "rect", "x": 27, "y": 17, "width": 10, "height": 2, "color": "#14161f", "alpha_lock": true },
                        { "type": "pixels", "points": [[29, 17], [34, 17]], "color": "#5ef2ff", "alpha_lock": true }
                    ]
                },
                {
                    "name": "sword",
                    "layer": "Sword",
                    "casts_shadow_on": ["torso", "cape"],
                    "shapes": [
                        {
                            "type": "sdf_boolean",
                            "nodes": [
                                { "op": "union", "shape": "polygon", "points": [[47.0, 12.0], [50.0, 16.0], [49.0, 38.0], [45.0, 38.0], [44.0, 16.0]] }
                            ]
                        }
                    ],
                    "shading": {
                        "palette": "blade",
                        "profile": "flat_bevel",
                        "bevel_px": 2.0,
                        "material": "metal",
                        "dither": "none"
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "selout": true
                    },
                    "details": [
                        { "type": "rect", "x": 42, "y": 38, "width": 10, "height": 2, "color": "#d9a738", "alpha_lock": false },
                        { "type": "rect", "x": 46, "y": 40, "width": 2, "height": 5, "color": "#6e4730", "alpha_lock": false },
                        { "type": "pixels", "points": [[46, 45], [47, 45]], "color": "#f2cb57", "alpha_lock": false }
                    ]
                }
            ]
        })
    );

    assert_eq!(compiled["layers"].as_array().unwrap().len(), 5);
    assert_eq!(store.current().layers.len(), initial_layer_count + 5);
    assert_eq!(compiled["lint"]["exterior_orphans"].as_array().unwrap().len(), 0);
    assert_eq!(compiled["lint"]["pinholes"].as_array().unwrap().len(), 0);

    // Perceive composite: components + skeleton + constrictions
    let perceived = tool_json(
        &mut store,
        "canvas_perceive",
        json!({ "include_skeleton": true }),
    );
    assert!(perceived["components"].as_array().unwrap().len() >= 8);
    assert!(perceived["skeleton"]["opaque_pixels"].as_u64().unwrap() > 400);

    // Diagnostic ruler PNG snapshot
    let diag = call_tool(
        &mut store,
        "canvas_diagnostic_snapshot",
        json!({
            "scale": 6,
            "checkerboard": true,
            "grid": true,
            "show_rulers": true,
            "show_component_boxes": false,
            "show_lint_markers": true
        }),
    );
    let diag_b64 = diag["content"][1]["data"].as_str().expect("png b64");
    let diag_bytes = base64::decode(diag_b64).expect("valid b64");
    let diag_img = decode_png(&diag_bytes).expect("valid diagnostic png");
    assert_eq!((diag_img.width, diag_img.height), (64 * 6 + 26, 64 * 6 + 16));

    // Clean 6x upscaled snapshot
    let snap = call_tool(
        &mut store,
        "canvas_snapshot",
        json!({ "scale": 6, "checkerboard": true, "grid": false }),
    );
    let snap_bytes = base64::decode(snap["content"][1]["data"].as_str().unwrap()).unwrap();
    let snap_img = decode_png(&snap_bytes).unwrap();
    assert_eq!((snap_img.width, snap_img.height), (64 * 6, 64 * 6));

    // Optional visual showcase export when env var is set
    if let Ok(out_dir) = std::env::var("PYXROSS_SHOWCASE_DIR") {
        let _ = std::fs::create_dir_all(&out_dir);
        let _ = std::fs::write(format!("{out_dir}/knight_6x.png"), &snap_bytes);
        let _ = std::fs::write(format!("{out_dir}/knight_diagnostic_6x.png"), &diag_bytes);
    }

    // Verify atomic Undo -> Redo -> Undo on multi-layer compile_sprite!
    let before_undo_comp = store
        .current()
        .layers
        .composite_layers(&store.current().tile_palette);
    let _ = call_tool(&mut store, "undo", json!({}));
    assert_eq!(store.current().layers.len(), initial_layer_count);
    let after_undo_comp = store
        .current()
        .layers
        .composite_layers(&store.current().tile_palette);
    assert!(after_undo_comp.as_bytes().iter().all(|&b| b == 0));

    let _ = call_tool(&mut store, "redo", json!({}));
    assert_eq!(store.current().layers.len(), initial_layer_count + 5);
    let after_redo_comp = store
        .current()
        .layers
        .composite_layers(&store.current().tile_palette);
    assert_eq!(before_undo_comp.as_bytes(), after_redo_comp.as_bytes());
}

#[test]
fn mcp_lint_autofix_construct_shade_outline_and_component_warp() {
    let mut store = new_store(32, 32);

    // 1. Synthesize a 5-step ramp and add to project palette
    let ramp_res = tool_json(
        &mut store,
        "palette_synthesize_ramp",
        json!({
            "base_color": "#4a8a5e",
            "steps": 5,
            "add_to_project_palette": true
        }),
    );
    let ramp: Vec<String> = ramp_res["ramps"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ramp.len(), 5);

    // 2. Construct a tapered limb chain with draw_construct
    let _ = tool_json(
        &mut store,
        "draw_construct",
        json!({
            "kind": "limb_chain",
            "joints": [[12.0, 8.0, 4.0], [16.0, 16.0, 5.0], [16.0, 24.0, 3.5]],
            "color": ramp[2]
        }),
    );

    // 3. Apply 2.5D cylindrical shading + selout outline
    let _ = tool_json(
        &mut store,
        "draw_auto_shade",
        json!({
            "profile": "cylinder_v",
            "ramp": ramp,
            "material": "cloth",
            "dither": "bayer2x2"
        }),
    );
    let _ = tool_json(
        &mut store,
        "draw_auto_outline",
        json!({
            "placement": "outside",
            "connectivity": "clean4",
            "selout": true
        }),
    );

    // 4. Plant an exterior orphan and a pinhole, verify lint catches them, autofix cleans them
    let _ = call_tool(
        &mut store,
        "draw_pixels",
        json!({
            "pixels": [
                [2, 2, "#ff00ffff"],
                [16, 16, "#00000000"]
            ]
        }),
    );
    let lint_before = tool_json(&mut store, "canvas_lint", json!({}));
    assert!(!lint_before["exterior_orphans"].as_array().unwrap().is_empty());
    assert!(!lint_before["pinholes"].as_array().unwrap().is_empty());

    let fixed = tool_json(
        &mut store,
        "canvas_autofix",
        json!({
            "fill_pinholes": true,
            "remove_exterior_orphans": true,
            "trim_outline_doubles": true
        }),
    );
    assert!(fixed["summary"]["pinholes_filled"].as_u64().unwrap() >= 1);
    assert!(fixed["summary"]["exterior_orphans_removed"].as_u64().unwrap() >= 1);
    assert_eq!(fixed["lint"]["exterior_orphans"].as_array().unwrap().len(), 0);
    assert_eq!(fixed["lint"]["pinholes"].as_array().unwrap().len(), 0);

    // 5. Perceive components and rotate one component via RotSprite, then anchor_warp
    let perc = tool_json(&mut store, "canvas_perceive", json!({ "include_skeleton": false }));
    let first_comp_id = perc["components"][0]["id"].as_u64().unwrap();
    let _ = tool_json(
        &mut store,
        "edit_component_or_warp",
        json!({
            "mode": "component",
            "component_id": first_comp_id,
            "op": "rotate",
            "angle_deg": 20.0,
            "algorithm": "rotsprite"
        }),
    );
    let _ = tool_json(
        &mut store,
        "edit_component_or_warp",
        json!({
            "mode": "anchor_warp",
            "anchors": [
                { "src": [16.0, 16.0], "dst": [18.0, 16.0] },
                { "src": [16.0, 24.0], "dst": [16.0, 24.0] }
            ],
            "falloff_radius": 8.0
        }),
    );
}
