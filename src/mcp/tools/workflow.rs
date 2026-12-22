//! Workflow, validation, checkpoints, landmarks, palette symbols, and voxel
//! guide MCP tools.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::core::assist::voxel::{render_voxel_guide, VoxelDirection, VoxelModel};
use crate::core::assist::workflow::{
    compute_consistency_report, evaluate_ready_check, region_key, Landmark, PaletteSymbolMap,
    ReadyCheckConfig, RegionProgress, MAX_CONSISTENCY_FRAMES,
};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::layer_commands::{LayerAddCommand, LayerProperty, LayerPropertyCommand};
use crate::core::math::Rect2i;
use crate::core::undo::{CompositeCommand, DeltaRecorder};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::assist::{
    find_layer_buffer_by_name, lint_report_to_json, parse_palette_arg, rgba_to_hex,
};
use crate::mcp::tools::{
    edit_layer_region_undoable, parse_color, parse_region_or_rect, resolve_layer_id,
};
use crate::ui::project::{ProjectCheckpoint, ProjectSession, ProjectStore};

/// Maximum number of named checkpoints retained in memory per project.
const MAX_CHECKPOINTS: usize = 32;

/// Maximum combined pixel-buffer byte budget across all retained checkpoints.
const MAX_CHECKPOINT_TOTAL_BYTES: usize = 256 * 1024 * 1024;

/// Deterministic high-contrast fallback colors for stamping voxel guide symbols
/// that are not mapped in `symbol_colors` or `proj.assist.palette_symbols`.
const VOXEL_FALLBACK_COLORS: &[[u8; 4]] = &[
    [230, 85, 85, 255],
    [85, 195, 115, 255],
    [85, 145, 235, 255],
    [235, 195, 70, 255],
    [195, 100, 230, 255],
    [75, 210, 210, 255],
    [240, 140, 70, 255],
    [220, 110, 175, 255],
    [155, 215, 80, 255],
    [125, 125, 240, 255],
    [245, 225, 140, 255],
    [140, 220, 185, 255],
    [185, 145, 105, 255],
    [210, 210, 220, 255],
    [145, 165, 185, 255],
    [95, 95, 110, 255],
];

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "palette_symbols_get",
            description: "Get the project's single-character ASCII palette symbol map, optionally auto-populating unmapped colors from the active palette and canvas/region.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "auto_populate": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, auto-assign symbols for unmapped colors from the targeted region/canvas and active project palette."
                    },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer", "minimum": 1 },
                            "height": { "type": "integer", "minimum": 1 }
                        }
                    },
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "palette_symbols_set",
            description: "Set, update, remove, clear, or auto-assign entries in the project's single-character ASCII palette symbol map.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "symbols": {
                        "type": "object",
                        "description": "Map of single-character ASCII symbol (excluding digits, '.', '?') to hex color string or { color, label? }.",
                        "additionalProperties": true
                    },
                    "remove": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Single-character symbols to remove."
                    },
                    "clear": {
                        "type": "boolean",
                        "default": false,
                        "description": "Clear existing symbols before applying updates."
                    },
                    "auto_assign_from_canvas": {
                        "type": "boolean",
                        "default": false,
                        "description": "Auto-assign symbols for unmapped opaque colors on the composite canvas."
                    },
                    "auto_assign_from_palette": {
                        "type": "boolean",
                        "default": false,
                        "description": "Auto-assign symbols for unmapped opaque colors in the active project palette."
                    }
                }
            }),
        },
        ToolDef {
            name: "landmark_set",
            description: "Create or update a named anatomical/anchor landmark inside a tile-grid region.",
            input_schema: json!({
                "type": "object",
                "required": ["name", "x", "y"],
                "properties": {
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Tile-grid region (defaults to { col: 0, row: 0 })."
                    },
                    "name": { "type": "string", "description": "Landmark name (e.g. 'neck', 'shoulder', 'tail_base')." },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "note": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "landmark_get",
            description: "Retrieve landmarks for a specific region or across all regions, with optional name filtering.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "name": { "type": "string", "description": "Optional exact landmark name filter." }
                }
            }),
        },
        ToolDef {
            name: "landmark_delete",
            description: "Delete a named landmark from a tile-grid region.",
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Tile-grid region (defaults to { col: 0, row: 0 })."
                    },
                    "name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "style_guide_set",
            description: "Update the project's persistent art direction style guide, object specs, and/or per-region workflow progress.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "light_dir": { "type": ["string", "null"] },
                    "outline_px": { "type": ["integer", "null"], "minimum": 0, "maximum": 255 },
                    "outline_rules": { "type": ["string", "null"] },
                    "dithering": { "type": ["string", "null"] },
                    "notes": { "type": ["string", "null"] },
                    "object_specs": {
                        "type": "object",
                        "description": "Map of object spec name to description string (or null to remove), merged into style_guide.object_specs.",
                        "additionalProperties": { "type": ["string", "null"] }
                    },
                    "progress": {
                        "type": "object",
                        "required": ["region", "status"],
                        "properties": {
                            "region": {
                                "type": "object",
                                "required": ["col", "row"],
                                "properties": {
                                    "col": { "type": "integer", "minimum": 0 },
                                    "row": { "type": "integer", "minimum": 0 }
                                }
                            },
                            "status": { "type": "string" },
                            "ready": { "type": "boolean" },
                            "notes": { "type": ["string", "null"] },
                            "blocking_issues": {
                                "type": "array",
                                "items": { "type": "string" }
                            }
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "style_guide_get",
            description: "Retrieve the project's art direction style guide and per-region progress map.",
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        },
        ToolDef {
            name: "anim_consistency_report",
            description: "Audit bounding-box stability, opaque area consistency, centroid drift, shared vs inconsistent colors, and optional horizontal mirror pairs across regions or animation frames.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "regions": {
                        "type": "array",
                        "description": "Explicit list of tile-grid regions to compare. When omitted, uses active animation frames (or all occupied grid regions if the active animation is empty).",
                        "items": {
                            "type": "object",
                            "required": ["col", "row"],
                            "properties": {
                                "col": { "type": "integer", "minimum": 0 },
                                "row": { "type": "integer", "minimum": 0 },
                                "label": { "type": "string" }
                            }
                        }
                    },
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "mirror_pairs": {
                        "type": "array",
                        "description": "Pairs of 0-based frame indices [left_idx, right_idx] to verify horizontal mirroring.",
                        "items": {
                            "type": "array",
                            "items": { "type": "integer", "minimum": 0 },
                            "minItems": 2,
                            "maxItems": 2
                        }
                    },
                    "max_bbox_jump_px": { "type": "integer", "default": 4 },
                    "max_area_ratio_diff": { "type": "number", "default": 0.5 },
                    "mirror_exact_required": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDef {
            name: "region_ready_check",
            description: "Run a combined pixel-art lint, palette-leak, and optional layer-fit quality gate on a region or rect, optionally recording readiness into project progress.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer", "minimum": 1 },
                            "height": { "type": "integer", "minimum": 1 }
                        }
                    },
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "reference_layer_name": { "type": "string" },
                    "forbid_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer", "default": 0 },
                    "allowed_palette": {
                        "description": "'project', 'symbols', or an array of hex/RGBA colors."
                    },
                    "max_orphans": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_pinholes": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_doubles": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_jaggies": { "type": "integer", "minimum": 0, "default": 4 },
                    "max_overhang_px": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_forbidden_overlap_px": { "type": "integer", "minimum": 0, "default": 0 },
                    "allow_palette_leaks": { "type": "boolean", "default": false },
                    "require_non_empty": { "type": "boolean", "default": true },
                    "low_contrast_threshold": { "type": "number", "default": 0.06 },
                    "record_progress": {
                        "type": "boolean",
                        "default": true,
                        "description": "When true and 'region' is provided, updates proj.assist.progress for that region."
                    }
                }
            }),
        },
        ToolDef {
            name: "checkpoint_save",
            description: "Save (or overwrite) an in-memory named snapshot of the project's layers, tile size, palettes, and assist metadata.",
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "checkpoint_list",
            description: "List all saved in-memory checkpoints for the active project.",
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        },
        ToolDef {
            name: "checkpoint_restore",
            description: "Restore a named project checkpoint. Records an undoable CompositeCommand when layer structure and canvas size match.",
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "render_voxel_guide",
            description: "Rasterize a 3D constructive voxel proxy model and project an orthographic 2D ASCII turnaround guide, optionally stamping it onto a guide layer.",
            input_schema: json!({
                "type": "object",
                "required": ["model"],
                "properties": {
                    "model": {
                        "type": "object",
                        "required": ["size", "primitives"],
                        "properties": {
                            "size": {
                                "type": "array",
                                "items": { "type": "integer", "minimum": 1, "maximum": 48 },
                                "minItems": 3,
                                "maxItems": 3
                            },
                            "primitives": {
                                "type": "array",
                                "items": { "type": "object" },
                                "description": "Constructive primitives with tag 'kind': 'box', 'ellipsoid', 'cylinder', or 'voxel'."
                            }
                        }
                    },
                    "direction": {
                        "type": "string",
                        "description": "Preset direction: front/S, front_right/SE, right/E, back_right/NE, back/N, back_left/NW, left/W, front_left/SW."
                    },
                    "yaw_deg": { "type": "number", "default": 0.0 },
                    "pitch_deg": { "type": "number", "default": 15.0 },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 },
                    "spaced": { "type": "boolean", "default": true },
                    "rulers": { "type": "boolean", "default": true },
                    "stamp_layer_name": { "type": "string", "description": "Optional layer name to stamp the rendered guide onto (created if missing)." },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer", "minimum": 1 },
                            "height": { "type": "integer", "minimum": 1 }
                        }
                    },
                    "symbol_colors": {
                        "type": "object",
                        "description": "Optional map of 1-char voxel symbol to color hex/RGBA when stamping.",
                        "additionalProperties": true
                    },
                    "clear_target": { "type": "boolean", "default": true }
                }
            }),
        },
    ]
}

pub fn handle(
    store: &mut ProjectStore,
    name: &str,
    args: &Value,
) -> Option<(ToolCallResult, bool)> {
    match name {
        "palette_symbols_get" => Some(handle_palette_symbols_get(store, args)),
        "palette_symbols_set" => Some(handle_palette_symbols_set(store, args)),
        "landmark_set" => Some(handle_landmark_set(store, args)),
        "landmark_get" => Some(handle_landmark_get(store, args)),
        "landmark_delete" => Some(handle_landmark_delete(store, args)),
        "style_guide_set" => Some(handle_style_guide_set(store, args)),
        "style_guide_get" => Some(handle_style_guide_get(store)),
        "anim_consistency_report" => Some(handle_anim_consistency_report(store, args)),
        "region_ready_check" => Some(handle_region_ready_check(store, args)),
        "checkpoint_save" => Some(handle_checkpoint_save(store, args)),
        "checkpoint_list" => Some(handle_checkpoint_list(store)),
        "checkpoint_restore" => Some(handle_checkpoint_restore(store, args)),
        "render_voxel_guide" => Some(handle_render_voxel_guide(store, args)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Palette symbol tools
// ---------------------------------------------------------------------------

fn handle_palette_symbols_get(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let auto_populate = args
        .get("auto_populate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let proj = store.current_mut();
    let mut mutated = false;

    if auto_populate {
        let before = proj.assist.palette_symbols.symbols.len();
        let has_region_or_rect = args.get("region").is_some_and(|v| !v.is_null())
            || args.get("rect").is_some_and(|v| !v.is_null());
        let has_layer = args.get("layer_id").is_some_and(|v| !v.is_null())
            || args.get("layer_name").is_some_and(|v| !v.is_null());

        if has_region_or_rect || has_layer {
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
                Ok(r) => r,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            let buf = match get_target_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            proj.assist.palette_symbols.ensure_from_buffer(&buf, rect);
        } else {
            let (cw, ch) = proj.layers.canvas_size();
            let composite = proj.layers.composite_layers(&proj.tile_palette);
            let full = Rect2i::new(0, 0, cw as i32, ch as i32);
            proj.assist
                .palette_symbols
                .ensure_from_buffer(&composite, full);
            if let Some(pal) = proj.palettes.get(proj.active_palette) {
                let entries = pal.entries().to_vec();
                proj.assist.palette_symbols.ensure_from_palette(&entries);
            }
        }

        if proj.assist.palette_symbols.symbols.len() != before {
            proj.mark_dirty();
            mutated = true;
        }
    }

    (
        ToolCallResult::json(&palette_symbols_json(&proj.assist.palette_symbols)),
        mutated,
    )
}

fn handle_palette_symbols_set(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let mut map = proj.assist.palette_symbols.clone();

    if args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
        map.symbols.clear();
        map.labels.clear();
    }

    if let Some(remove_val) = args.get("remove").filter(|v| !v.is_null()) {
        let Some(arr) = remove_val.as_array() else {
            return (
                ToolCallResult::error("'remove' must be an array of single-character strings"),
                false,
            );
        };
        for item in arr {
            let Some(s) = item.as_str() else {
                return (
                    ToolCallResult::error("each entry in 'remove' must be a string"),
                    false,
                );
            };
            let ch = match parse_single_char(s) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            map.remove_symbol(ch);
        }
    }

    if let Some(symbols_val) = args.get("symbols").filter(|v| !v.is_null()) {
        let Some(obj) = symbols_val.as_object() else {
            return (ToolCallResult::error("'symbols' must be an object"), false);
        };
        for (key, val) in obj {
            let ch = match parse_single_char(key) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            let (color, label) = if let Some(entry) = val.as_object() {
                let Some(color_val) = entry.get("color") else {
                    return (
                        ToolCallResult::error(format!(
                            "symbol '{ch}' object must contain a 'color' field"
                        )),
                        false,
                    );
                };
                let c = match parse_color(color_val) {
                    Ok(c) => c,
                    Err(e) => {
                        return (ToolCallResult::error(format!("symbol '{ch}': {e}")), false);
                    }
                };
                let label = match entry.get("label") {
                    None => map.labels.get(&ch).cloned(),
                    Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => {
                        return (
                            ToolCallResult::error(format!(
                                "symbol '{ch}': 'label' must be a string"
                            )),
                            false,
                        );
                    }
                };
                (c, label)
            } else {
                let c = match parse_color(val) {
                    Ok(c) => c,
                    Err(e) => {
                        return (ToolCallResult::error(format!("symbol '{ch}': {e}")), false);
                    }
                };
                let existing_label = map.labels.get(&ch).cloned();
                (c, existing_label)
            };

            if let Err(e) = map.set_symbol(ch, [color.r, color.g, color.b, color.a], label) {
                return (ToolCallResult::error(e), false);
            }
        }
    }

    if args
        .get("auto_assign_from_canvas")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let (cw, ch) = proj.layers.canvas_size();
        let composite = proj.layers.composite_layers(&proj.tile_palette);
        let full = Rect2i::new(0, 0, cw as i32, ch as i32);
        map.ensure_from_buffer(&composite, full);
    }

    if args
        .get("auto_assign_from_palette")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        if let Some(pal) = proj.palettes.get(proj.active_palette) {
            map.ensure_from_palette(pal.entries());
        }
    }

    proj.assist.palette_symbols = map;
    proj.mark_dirty();

    (
        ToolCallResult::json(&palette_symbols_json(&proj.assist.palette_symbols)),
        true,
    )
}

fn palette_symbols_json(map: &PaletteSymbolMap) -> Value {
    let mut entries = Map::new();
    for (&ch, &rgba) in &map.symbols {
        let mut obj = Map::new();
        obj.insert("hex".to_owned(), Value::String(rgba_to_hex(rgba)));
        obj.insert("rgba".to_owned(), json!(rgba));
        if let Some(label) = map.labels.get(&ch) {
            obj.insert("label".to_owned(), Value::String(label.clone()));
        }
        entries.insert(ch.to_string(), Value::Object(obj));
    }
    json!({
        "symbols": Value::Object(entries),
        "count": map.symbols.len(),
        "transparent": ".",
        "unknown": "?"
    })
}

// ---------------------------------------------------------------------------
// Landmark tools
// ---------------------------------------------------------------------------

fn handle_landmark_set(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (col, row) = match parse_region_coords(args.get("region"), true) {
        Ok(Some(pair)) => pair,
        Ok(None) => (0, 0),
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let Some(name) = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            ToolCallResult::error("'name' is required and must be a non-empty string"),
            false,
        );
    };
    let Some(x) = args.get("x").and_then(|v| v.as_i64()) else {
        return (ToolCallResult::error("'x' is required (integer)"), false);
    };
    let Some(y) = args.get("y").and_then(|v| v.as_i64()) else {
        return (ToolCallResult::error("'y' is required (integer)"), false);
    };
    let note = match args.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return (ToolCallResult::error("'note' must be a string"), false),
    };

    let landmark = Landmark {
        name: name.to_owned(),
        x: x as i32,
        y: y as i32,
        note,
    };
    let key = region_key(col, row);
    let proj = store.current_mut();
    let list = proj.assist.landmarks.entry(key.clone()).or_default();
    let replaced = if let Some(existing) = list.iter_mut().find(|l| l.name == landmark.name) {
        *existing = landmark.clone();
        true
    } else {
        list.push(landmark.clone());
        false
    };
    let total_in_region = list.len();
    proj.mark_dirty();

    (
        ToolCallResult::json(&json!({
            "region": { "col": col, "row": row },
            "region_key": key,
            "landmark": landmark,
            "replaced": replaced,
            "total_in_region": total_in_region
        })),
        true,
    )
}

fn handle_landmark_get(store: &ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let region_opt = match parse_region_coords(args.get("region"), false) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let name_filter = match args.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return (ToolCallResult::error("'name' must be a string"), false),
    };

    let proj = store.current();
    if let Some((col, row)) = region_opt {
        let key = region_key(col, row);
        let landmarks: Vec<&Landmark> = proj
            .assist
            .landmarks
            .get(&key)
            .map(|list| {
                list.iter()
                    .filter(|l| name_filter.is_none_or(|f| l.name == f))
                    .collect()
            })
            .unwrap_or_default();
        return (
            ToolCallResult::json(&json!({
                "region": { "col": col, "row": row },
                "region_key": key,
                "landmarks": landmarks,
                "count": landmarks.len()
            })),
            false,
        );
    }

    let mut regions_map = Map::new();
    let mut total_count = 0usize;
    for (key, list) in &proj.assist.landmarks {
        let filtered: Vec<&Landmark> = list
            .iter()
            .filter(|l| name_filter.is_none_or(|f| l.name == f))
            .collect();
        if !filtered.is_empty() || name_filter.is_none() {
            total_count += filtered.len();
            regions_map.insert(key.clone(), json!(filtered));
        }
    }

    (
        ToolCallResult::json(&json!({
            "regions": Value::Object(regions_map),
            "total_count": total_count
        })),
        false,
    )
}

fn handle_landmark_delete(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (col, row) = match parse_region_coords(args.get("region"), true) {
        Ok(Some(pair)) => pair,
        Ok(None) => (0, 0),
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let Some(name) = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            ToolCallResult::error("'name' is required and must be a non-empty string"),
            false,
        );
    };

    let key = region_key(col, row);
    let proj = store.current_mut();
    let mut removed = false;
    let mut should_remove_key = false;

    if let Some(list) = proj.assist.landmarks.get_mut(&key) {
        let before = list.len();
        list.retain(|l| l.name != name);
        removed = list.len() != before;
        should_remove_key = list.is_empty();
    }
    if should_remove_key {
        proj.assist.landmarks.remove(&key);
    }
    if removed {
        proj.mark_dirty();
    }

    (
        ToolCallResult::json(&json!({
            "region": { "col": col, "row": row },
            "region_key": key,
            "name": name,
            "removed": removed
        })),
        removed,
    )
}

// ---------------------------------------------------------------------------
// Style guide & progress tools
// ---------------------------------------------------------------------------

fn handle_style_guide_set(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let mut guide = proj.assist.style_guide.clone();
    let mut progress_map = proj.assist.progress.clone();

    if let Some(v) = args.get("light_dir") {
        guide.light_dir = match parse_nullable_string(v, "light_dir") {
            Ok(opt) => opt,
            Err(e) => return (ToolCallResult::error(e), false),
        };
    }
    if let Some(v) = args.get("outline_px") {
        guide.outline_px = match v {
            Value::Null => None,
            Value::Number(n) => {
                let Some(val) = n.as_u64().filter(|&u| u <= u8::MAX as u64) else {
                    return (
                        ToolCallResult::error("'outline_px' must be an integer in 0..=255"),
                        false,
                    );
                };
                Some(val as u8)
            }
            _ => {
                return (
                    ToolCallResult::error("'outline_px' must be an integer in 0..=255 or null"),
                    false,
                );
            }
        };
    }
    if let Some(v) = args.get("outline_rules") {
        guide.outline_rules = match parse_nullable_string(v, "outline_rules") {
            Ok(opt) => opt,
            Err(e) => return (ToolCallResult::error(e), false),
        };
    }
    if let Some(v) = args.get("dithering") {
        guide.dithering = match parse_nullable_string(v, "dithering") {
            Ok(opt) => opt,
            Err(e) => return (ToolCallResult::error(e), false),
        };
    }
    if let Some(v) = args.get("notes") {
        guide.notes = match parse_nullable_string(v, "notes") {
            Ok(opt) => opt,
            Err(e) => return (ToolCallResult::error(e), false),
        };
    }

    if let Some(specs_val) = args.get("object_specs").filter(|v| !v.is_null()) {
        let Some(obj) = specs_val.as_object() else {
            return (
                ToolCallResult::error("'object_specs' must be an object"),
                false,
            );
        };
        for (spec_name, spec_val) in obj {
            match spec_val {
                Value::Null => {
                    guide.object_specs.remove(spec_name);
                }
                Value::String(s) => {
                    guide.object_specs.insert(spec_name.clone(), s.clone());
                }
                _ => {
                    return (
                        ToolCallResult::error(format!(
                            "object_specs['{spec_name}'] must be a string or null"
                        )),
                        false,
                    );
                }
            }
        }
    }

    if let Some(prog_val) = args.get("progress").filter(|v| !v.is_null()) {
        let Some(obj) = prog_val.as_object() else {
            return (ToolCallResult::error("'progress' must be an object"), false);
        };
        let (col, row) = match parse_region_coords(obj.get("region"), false) {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                return (
                    ToolCallResult::error("progress.region ({ col, row }) is required"),
                    false,
                );
            }
            Err(e) => return (ToolCallResult::error(e), false),
        };
        let Some(status) = obj.get("status").and_then(|v| v.as_str()) else {
            return (
                ToolCallResult::error("progress.status (string) is required"),
                false,
            );
        };
        let key = region_key(col, row);
        let entry = progress_map
            .entry(key)
            .or_insert_with(RegionProgress::default);
        entry.status = status.to_owned();

        if let Some(ready_val) = obj.get("ready").filter(|v| !v.is_null()) {
            let Some(ready) = ready_val.as_bool() else {
                return (
                    ToolCallResult::error("progress.ready must be a boolean"),
                    false,
                );
            };
            entry.ready = ready;
        } else {
            entry.ready = status.eq_ignore_ascii_case("ready");
        }

        if let Some(notes_val) = obj.get("notes") {
            entry.notes = match parse_nullable_string(notes_val, "progress.notes") {
                Ok(opt) => opt,
                Err(e) => return (ToolCallResult::error(e), false),
            };
        }

        if let Some(issues_val) = obj.get("blocking_issues").filter(|v| !v.is_null()) {
            let Some(arr) = issues_val.as_array() else {
                return (
                    ToolCallResult::error("progress.blocking_issues must be an array of strings"),
                    false,
                );
            };
            let mut issues = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return (
                        ToolCallResult::error(
                            "each progress.blocking_issues entry must be a string",
                        ),
                        false,
                    );
                };
                issues.push(s.to_owned());
            }
            entry.blocking_issues = issues;
        }
    }

    proj.assist.style_guide = guide;
    proj.assist.progress = progress_map;
    proj.mark_dirty();

    (
        ToolCallResult::json(&json!({
            "style_guide": proj.assist.style_guide,
            "progress": proj.assist.progress
        })),
        true,
    )
}

fn handle_style_guide_get(store: &ProjectStore) -> (ToolCallResult, bool) {
    let proj = store.current();
    (
        ToolCallResult::json(&json!({
            "style_guide": proj.assist.style_guide,
            "progress": proj.assist.progress
        })),
        false,
    )
}

// ---------------------------------------------------------------------------
// Animation / multi-region consistency & ready check tools
// ---------------------------------------------------------------------------

fn handle_anim_consistency_report(store: &ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current();
    let (cw, ch) = proj.layers.canvas_size();
    let full = Rect2i::new(0, 0, cw as i32, ch as i32);
    let tw = proj.tile_size.w.max(1) as i32;
    let th = proj.tile_size.h.max(1) as i32;

    let buf = match get_target_buffer(proj, args) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut frame_specs: Vec<(String, Rect2i)> = Vec::new();
    if let Some(regions_val) = args.get("regions").filter(|v| !v.is_null()) {
        let Some(arr) = regions_val.as_array() else {
            return (
                ToolCallResult::error("'regions' must be an array of { col, row, label? }"),
                false,
            );
        };
        if arr.len() > MAX_CONSISTENCY_FRAMES {
            return (
                ToolCallResult::error(format!(
                    "'regions' count {} exceeds maximum {MAX_CONSISTENCY_FRAMES}",
                    arr.len()
                )),
                false,
            );
        }
        for (idx, item) in arr.iter().enumerate() {
            let (col, row) = match parse_region_coords(Some(item), false) {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    return (
                        ToolCallResult::error(format!(
                            "regions[{idx}] must be an object with col and row"
                        )),
                        false,
                    );
                }
                Err(e) => return (ToolCallResult::error(format!("regions[{idx}]: {e}")), false),
            };
            let label = item
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| region_key(col, row));
            let req = Rect2i::new(col.saturating_mul(tw), row.saturating_mul(th), tw, th);
            let inter = req.intersection(full);
            if inter.is_empty() {
                return (
                    ToolCallResult::error(format!(
                        "region ({col}, {row}) is outside canvas ({cw}x{ch}, tile_size={tw}x{th})"
                    )),
                    false,
                );
            }
            frame_specs.push((label, inter));
        }
    } else if !proj.sequence().is_empty() {
        if proj.sequence().len() > MAX_CONSISTENCY_FRAMES {
            return (
                ToolCallResult::error(format!(
                    "animation sequence frame count {} exceeds maximum {MAX_CONSISTENCY_FRAMES}",
                    proj.sequence().len()
                )),
                false,
            );
        }
        for (idx, frame) in proj.sequence().iter().enumerate() {
            let label = if frame.region.name.is_empty() {
                format!("frame_{idx}")
            } else {
                frame.region.name.clone()
            };
            frame_specs.push((label, frame.region.rect));
        }
    } else {
        let cols = (cw as i32) / tw;
        let rows = (ch as i32) / th;
        for row in 0..rows {
            for col in 0..cols {
                let rect = Rect2i::new(col * tw, row * th, tw, th);
                if has_any_opaque_pixel(&buf, rect) {
                    if frame_specs.len() >= MAX_CONSISTENCY_FRAMES {
                        return (
                            ToolCallResult::error(format!(
                                "consistency report frame count exceeds maximum {MAX_CONSISTENCY_FRAMES}"
                            )),
                            false,
                        );
                    }
                    frame_specs.push((region_key(col, row), rect));
                }
            }
        }
    }

    let mut mirror_pairs: Vec<(usize, usize)> = Vec::new();
    if let Some(pairs_val) = args.get("mirror_pairs").filter(|v| !v.is_null()) {
        let Some(arr) = pairs_val.as_array() else {
            return (
                ToolCallResult::error("'mirror_pairs' must be an array of [idx_a, idx_b] pairs"),
                false,
            );
        };
        for (idx, item) in arr.iter().enumerate() {
            let Some(pair) = item.as_array() else {
                return (
                    ToolCallResult::error(format!("mirror_pairs[{idx}] must be a 2-element array")),
                    false,
                );
            };
            if pair.len() != 2 {
                return (
                    ToolCallResult::error(format!(
                        "mirror_pairs[{idx}] must have exactly 2 indices"
                    )),
                    false,
                );
            }
            let Some(a) = pair[0].as_u64() else {
                return (
                    ToolCallResult::error(format!(
                        "mirror_pairs[{idx}][0] must be a non-negative integer"
                    )),
                    false,
                );
            };
            let Some(b) = pair[1].as_u64() else {
                return (
                    ToolCallResult::error(format!(
                        "mirror_pairs[{idx}][1] must be a non-negative integer"
                    )),
                    false,
                );
            };
            mirror_pairs.push((a as usize, b as usize));
        }
    }

    let max_bbox_jump_px = args
        .get("max_bbox_jump_px")
        .and_then(|v| v.as_i64())
        .unwrap_or(4) as i32;
    let max_area_ratio_diff = match args.get("max_area_ratio_diff") {
        None | Some(Value::Null) => 0.5f32,
        Some(val) => {
            let Some(raw) = val.as_f64() else {
                return (
                    ToolCallResult::error(
                        "'max_area_ratio_diff' must be a finite non-negative number",
                    ),
                    false,
                );
            };
            let v = raw as f32;
            if !raw.is_finite() || !v.is_finite() || v < 0.0 {
                return (
                    ToolCallResult::error(
                        "'max_area_ratio_diff' must be a finite non-negative number",
                    ),
                    false,
                );
            }
            v
        }
    };
    let mirror_exact_required = args
        .get("mirror_exact_required")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let frame_refs: Vec<(&str, &PixelBuffer, Rect2i)> = frame_specs
        .iter()
        .map(|(label, rect)| (label.as_str(), &buf, *rect))
        .collect();

    let report = match compute_consistency_report(
        &frame_refs,
        &mirror_pairs,
        max_bbox_jump_px,
        max_area_ratio_diff,
        mirror_exact_required,
    ) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let frames_json: Vec<Value> = report
        .frames
        .iter()
        .map(|f| {
            let colors_hex: Vec<String> = f.colors.iter().map(|&rgba| rgba_to_hex(rgba)).collect();
            json!({
                "label": f.label,
                "opaque_pixels": f.opaque_pixels,
                "bbox": f.bbox,
                "centroid": f.centroid,
                "unique_colors": f.unique_colors,
                "colors": colors_hex
            })
        })
        .collect();

    let shared_colors: Vec<String> = report
        .shared_colors
        .iter()
        .map(|&rgba| rgba_to_hex(rgba))
        .collect();

    let inconsistent_colors: Vec<Value> = report
        .inconsistent_colors
        .iter()
        .map(|(rgba, indices)| {
            json!({
                "hex": rgba_to_hex(*rgba),
                "rgba": rgba,
                "frame_indices": indices
            })
        })
        .collect();

    (
        ToolCallResult::json(&json!({
            "passed": report.passed,
            "frames": frames_json,
            "bbox_width_range": report.bbox_width_range,
            "bbox_height_range": report.bbox_height_range,
            "area_range": report.area_range,
            "max_centroid_shift": report.max_centroid_shift,
            "shared_colors": shared_colors,
            "inconsistent_colors": inconsistent_colors,
            "mirror_checks": report.mirror_checks,
            "warnings": report.warnings
        })),
        false,
    )
}

fn handle_region_ready_check(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();

    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region_coords = match parse_region_coords(args.get("region"), false) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let buf = match get_target_buffer(proj, args) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let reference = match args.get("reference_layer_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => match find_layer_buffer_by_name(proj, name) {
            Ok(b) => Some(b),
            Err(e) => return (ToolCallResult::error(e), false),
        },
        Some(_) => {
            return (
                ToolCallResult::error("'reference_layer_name' must be a string"),
                false,
            );
        }
    };

    let forbid = match args.get("forbid_layer_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => match find_layer_buffer_by_name(proj, name) {
            Ok(b) => Some(b),
            Err(e) => return (ToolCallResult::error(e), false),
        },
        Some(_) => {
            return (
                ToolCallResult::error("'forbid_layer_name' must be a string"),
                false,
            );
        }
    };

    let max_expand_px = args
        .get("max_expand_px")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    let allowed_palette = match parse_allowed_palette_with_symbols(proj, args.get("allowed_palette"))
    {
        Ok(p) => p,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let defaults = ReadyCheckConfig::default();
    let config = ReadyCheckConfig {
        max_orphans: args
            .get("max_orphans")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_orphans),
        max_pinholes: args
            .get("max_pinholes")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_pinholes),
        max_doubles: args
            .get("max_doubles")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_doubles),
        max_jaggies: args
            .get("max_jaggies")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_jaggies),
        max_overhang_px: args
            .get("max_overhang_px")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_overhang_px),
        max_forbidden_overlap_px: args
            .get("max_forbidden_overlap_px")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(defaults.max_forbidden_overlap_px),
        allow_palette_leaks: args
            .get("allow_palette_leaks")
            .and_then(|v| v.as_bool())
            .unwrap_or(defaults.allow_palette_leaks),
        require_non_empty: args
            .get("require_non_empty")
            .and_then(|v| v.as_bool())
            .unwrap_or(defaults.require_non_empty),
        low_contrast_threshold: args
            .get("low_contrast_threshold")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .unwrap_or(defaults.low_contrast_threshold),
    };

    let report = evaluate_ready_check(
        &buf,
        rect,
        reference.as_ref(),
        forbid.as_ref(),
        max_expand_px,
        allowed_palette.as_deref(),
        &config,
    );

    let record_progress = args
        .get("record_progress")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let mut progress_recorded = false;
    let mut mutated = false;

    if record_progress {
        if let Some((col, row)) = region_coords {
            let key = region_key(col, row);
            let existing_notes = proj
                .assist
                .progress
                .get(&key)
                .and_then(|p| p.notes.clone());
            proj.assist.progress.insert(
                key,
                RegionProgress {
                    status: if report.ready {
                        "ready".to_owned()
                    } else {
                        "needs_fix".to_owned()
                    },
                    ready: report.ready,
                    blocking_issues: report.blocking_issues.clone(),
                    notes: existing_notes,
                },
            );
            proj.mark_dirty();
            progress_recorded = true;
            mutated = true;
        }
    }

    (
        ToolCallResult::json(&json!({
            "ready": report.ready,
            "blocking_issues": report.blocking_issues,
            "warnings": report.warnings,
            "opaque_pixels": report.opaque_pixels,
            "lint": lint_report_to_json(&report.lint),
            "layer_fit": report.layer_fit,
            "progress_recorded": progress_recorded
        })),
        mutated,
    )
}

// ---------------------------------------------------------------------------
// Checkpoint tools
// ---------------------------------------------------------------------------

fn checkpoint_byte_size(cp: &ProjectCheckpoint) -> usize {
    cp.layers
        .iter()
        .map(|layer| layer.buffer.as_bytes().len())
        .fold(0usize, usize::saturating_add)
}

fn push_checkpoint_with_budget(
    checkpoints: &mut Vec<ProjectCheckpoint>,
    cp: ProjectCheckpoint,
    max_count: usize,
    max_bytes: usize,
) -> bool {
    let overwritten = if let Some(pos) = checkpoints.iter().position(|c| c.name == cp.name) {
        checkpoints.remove(pos);
        true
    } else {
        false
    };
    let new_bytes = checkpoint_byte_size(&cp);
    let mut existing_bytes: usize = checkpoints
        .iter()
        .map(checkpoint_byte_size)
        .fold(0usize, usize::saturating_add);
    while !checkpoints.is_empty()
        && (checkpoints.len() >= max_count
            || existing_bytes.saturating_add(new_bytes) > max_bytes)
    {
        let removed = checkpoints.remove(0);
        existing_bytes = existing_bytes.saturating_sub(checkpoint_byte_size(&removed));
    }
    checkpoints.push(cp);
    overwritten
}

fn handle_checkpoint_save(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(cp_name) = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            ToolCallResult::error("'name' is required and must be a non-empty string"),
            false,
        );
    };

    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let layer_count = proj.layers.len();

    let cp = ProjectCheckpoint {
        name: cp_name.to_owned(),
        layers: proj.layers.clone(),
        tile_size: proj.tile_size,
        active_palette: proj.active_palette,
        palettes: proj.palettes.clone(),
        assist: proj.assist.clone(),
    };

    let overwritten = push_checkpoint_with_budget(
        &mut proj.checkpoints,
        cp,
        MAX_CHECKPOINTS,
        MAX_CHECKPOINT_TOTAL_BYTES,
    );

    (
        ToolCallResult::json(&json!({
            "name": cp_name,
            "overwritten": overwritten,
            "layer_count": layer_count,
            "canvas_width": cw,
            "canvas_height": ch,
            "total_checkpoints": proj.checkpoints.len()
        })),
        false,
    )
}

fn handle_checkpoint_list(store: &ProjectStore) -> (ToolCallResult, bool) {
    let proj = store.current();
    let list: Vec<Value> = proj
        .checkpoints
        .iter()
        .map(|cp| {
            let (cw, ch) = cp.layers.canvas_size();
            json!({
                "name": cp.name,
                "layer_count": cp.layers.len(),
                "canvas_width": cw,
                "canvas_height": ch
            })
        })
        .collect();
    (
        ToolCallResult::json(&json!({
            "checkpoints": list,
            "count": proj.checkpoints.len()
        })),
        false,
    )
}

fn handle_checkpoint_restore(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(cp_name) = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            ToolCallResult::error("'name' is required and must be a non-empty string"),
            false,
        );
    };

    let proj = store.current_mut();
    let Some(cp) = proj.checkpoints.iter().find(|c| c.name == cp_name).cloned() else {
        return (
            ToolCallResult::error(format!("checkpoint '{cp_name}' not found")),
            false,
        );
    };

    let (cw, ch) = cp.layers.canvas_size();
    let structure_matches = proj.layers.canvas_size() == (cw, ch)
        && proj.layers.len() == cp.layers.len()
        && proj
            .layers
            .iter()
            .zip(cp.layers.iter())
            .all(|(cur, snap)| cur.id == snap.id && cur.is_group == snap.is_group);

    let (undoable, undo_cleared) = if structure_matches {
        let full_rect = Rect2i::new(0, 0, cw as i32, ch as i32);
        let mut composite = CompositeCommand::new("Restore Checkpoint");

        for snap in cp.layers.iter() {
            if let Some(cur) = proj.layers.layer_mut(snap.id) {
                if !snap.is_group {
                    if let Some(recorder) =
                        DeltaRecorder::begin("Restore Checkpoint", snap.id, &cur.buffer, full_rect)
                    {
                        cur.buffer.copy_from(&snap.buffer);
                        if !recorder.is_empty_delta(&cur.buffer) {
                            composite.push(Box::new(recorder.finish(&cur.buffer)));
                        }
                    } else {
                        cur.buffer.copy_from(&snap.buffer);
                    }
                }
                if cur.name != snap.name {
                    let before = cur.name.clone();
                    cur.name = snap.name.clone();
                    composite.push(Box::new(LayerPropertyCommand::new(
                        snap.id,
                        LayerProperty::Rename(before),
                        LayerProperty::Rename(snap.name.clone()),
                    )));
                }
                if cur.visible != snap.visible {
                    let before = cur.visible;
                    cur.visible = snap.visible;
                    composite.push(Box::new(LayerPropertyCommand::new(
                        snap.id,
                        LayerProperty::Visible(before),
                        LayerProperty::Visible(snap.visible),
                    )));
                }
                if cur.opacity != snap.opacity {
                    let before = cur.opacity;
                    cur.opacity = snap.opacity;
                    composite.push(Box::new(LayerPropertyCommand::new(
                        snap.id,
                        LayerProperty::Opacity(before),
                        LayerProperty::Opacity(snap.opacity),
                    )));
                }
                if cur.blend != snap.blend {
                    let before = cur.blend;
                    cur.blend = snap.blend;
                    composite.push(Box::new(LayerPropertyCommand::new(
                        snap.id,
                        LayerProperty::Blend(before),
                        LayerProperty::Blend(snap.blend),
                    )));
                }
                cur.locked = snap.locked;
                cur.parent = snap.parent;
                cur.tilemap = snap.tilemap.clone();
                *cur.tilemap_cache.borrow_mut() = None;
            }
        }
        proj.layers.set_active(cp.layers.active_layer_id());

        let pushed_undo = if !composite.is_empty() {
            proj.undo.push(Box::new(composite));
            true
        } else {
            false
        };
        (pushed_undo, false)
    } else {
        proj.layers = cp.layers.clone();
        proj.undo.clear();
        (false, true)
    };

    proj.tile_size = cp.tile_size;
    proj.palettes = cp.palettes.clone();
    proj.active_palette = cp
        .active_palette
        .min(proj.palettes.len().saturating_sub(1));
    proj.assist = cp.assist.clone();
    proj.mark_dirty();

    (
        ToolCallResult::json(&json!({
            "restored": cp.name,
            "layer_count": proj.layers.len(),
            "canvas_width": cw,
            "canvas_height": ch,
            "undoable": undoable,
            "undo_cleared": undo_cleared
        })),
        true,
    )
}

// ---------------------------------------------------------------------------
// Voxel guide tool
// ---------------------------------------------------------------------------

fn handle_render_voxel_guide(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(model_val) = args.get("model") else {
        return (ToolCallResult::error("'model' is required"), false);
    };
    let model: VoxelModel = match serde_json::from_value(model_val.clone()) {
        Ok(m) => m,
        Err(e) => return (ToolCallResult::error(format!("invalid voxel model: {e}")), false),
    };

    let yaw_deg = if let Some(dir_str) = args.get("direction").and_then(|v| v.as_str()) {
        match VoxelDirection::from_name(dir_str) {
            Some(dir) => dir.yaw_deg(),
            None => {
                return (
                    ToolCallResult::error(format!(
                        "unknown direction '{dir_str}' (expected front/S, front_right/SE, right/E, back_right/NE, back/N, back_left/NW, left/W, front_left/SW)"
                    )),
                    false,
                );
            }
        }
    } else {
        args.get("yaw_deg")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as f32
    };

    let pitch_deg = args
        .get("pitch_deg")
        .and_then(|v| v.as_f64())
        .unwrap_or(15.0) as f32;
    let spaced = args.get("spaced").and_then(|v| v.as_bool()).unwrap_or(true);
    let rulers = args.get("rulers").and_then(|v| v.as_bool()).unwrap_or(true);

    let has_region_or_rect = args.get("region").is_some_and(|v| !v.is_null())
        || args.get("rect").is_some_and(|v| !v.is_null());

    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let target_rect = if has_region_or_rect {
        match parse_region_or_rect(args, cw, ch, proj.tile_size) {
            Ok(r) => Some(r),
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else {
        None
    };

    let default_w = target_rect
        .map(|r| r.w.max(1) as usize)
        .unwrap_or_else(|| proj.tile_size.w.max(1) as usize);
    let default_h = target_rect
        .map(|r| r.h.max(1) as usize)
        .unwrap_or_else(|| proj.tile_size.h.max(1) as usize);

    let width = args
        .get("width")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(default_w);
    let height = args
        .get("height")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(default_h);

    let guide = match render_voxel_guide(&model, yaw_deg, pitch_deg, width, height, spaced, rulers)
    {
        Ok(g) => g,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut mutated = false;
    let mut stamped_layer_json: Option<Value> = None;

    if let Some(stamp_name) = args
        .get("stamp_layer_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut custom_colors: BTreeMap<char, Color> = BTreeMap::new();
        if let Some(sym_val) = args.get("symbol_colors").filter(|v| !v.is_null()) {
            let Some(obj) = sym_val.as_object() else {
                return (
                    ToolCallResult::error(
                        "'symbol_colors' must be an object mapping 1-char symbols to colors",
                    ),
                    false,
                );
            };
            for (key, val) in obj {
                let ch = match parse_single_char(key) {
                    Ok(c) => c,
                    Err(e) => return (ToolCallResult::error(e), false),
                };
                let c = match parse_color(val) {
                    Ok(c) => c,
                    Err(e) => {
                        return (
                            ToolCallResult::error(format!("symbol_colors['{ch}']: {e}")),
                            false,
                        );
                    }
                };
                custom_colors.insert(ch, c);
            }
        }

        let clear_target = args
            .get("clear_target")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        if proj.layers.iter().any(|l| l.is_group && l.name == stamp_name) {
            return (
                ToolCallResult::error(format!(
                    "cannot stamp voxel guide onto group layer '{stamp_name}'"
                )),
                false,
            );
        }

        let existing_id = proj
            .layers
            .iter()
            .find(|l| !l.is_group && l.name == stamp_name)
            .map(|l| l.id);

        let (ox, oy) = target_rect.map(|r| (r.x, r.y)).unwrap_or((0, 0));
        let stamp_rect = Rect2i::new(ox, oy, guide.width as i32, guide.height as i32);
        let project_symbols = proj.assist.palette_symbols.clone();

        let mut pixels_written = 0usize;
        let (layer_id, created) = if let Some(id) = existing_id {
            match edit_layer_region_undoable(proj, id, stamp_rect, "Voxel Guide", |buf| {
                stamp_voxel_guide_pixels(
                    buf,
                    &guide.rows,
                    stamp_rect,
                    ox,
                    oy,
                    clear_target,
                    &custom_colors,
                    &project_symbols,
                    &mut pixels_written,
                );
            }) {
                Ok(changed) => {
                    if changed {
                        mutated = true;
                    }
                }
                Err(e) => return (ToolCallResult::error(e), mutated),
            }
            (id, false)
        } else {
            let id = proj.layers.add_layer(stamp_name);
            let position = proj.layers.len() - 1;
            let added_layer = proj
                .layers
                .layer(id)
                .expect("just-added voxel guide layer must exist")
                .clone();

            let mut composite = CompositeCommand::new("Stamp Voxel Guide");
            composite.push(Box::new(LayerAddCommand::new(added_layer, position)));

            let canvas_rect = Rect2i::new(0, 0, cw as i32, ch as i32);
            let clamped = stamp_rect.intersection(canvas_rect);
            if !clamped.is_empty() {
                let recorder = {
                    let layer = proj.layers.layer(id).unwrap();
                    DeltaRecorder::begin("Stamp Voxel Guide", id, &layer.buffer, clamped)
                };
                {
                    let layer = proj.layers.layer_mut(id).unwrap();
                    stamp_voxel_guide_pixels(
                        &mut layer.buffer,
                        &guide.rows,
                        stamp_rect,
                        ox,
                        oy,
                        clear_target,
                        &custom_colors,
                        &project_symbols,
                        &mut pixels_written,
                    );
                }
                if let Some(rec) = recorder {
                    let layer = proj.layers.layer(id).unwrap();
                    if !rec.is_empty_delta(&layer.buffer) {
                        composite.push(Box::new(rec.finish(&layer.buffer)));
                    }
                }
            }

            proj.undo.push(Box::new(composite));
            proj.mark_dirty();
            mutated = true;
            (id, true)
        };

        stamped_layer_json = Some(json!({
            "layer_id": layer_id.as_u64(),
            "layer_name": stamp_name,
            "created": created,
            "rect": {
                "x": stamp_rect.x,
                "y": stamp_rect.y,
                "width": stamp_rect.w,
                "height": stamp_rect.h
            },
            "pixels_written": pixels_written
        }));
    }

    let mut out = json!({
        "width": guide.width,
        "height": guide.height,
        "yaw_deg": guide.yaw_deg,
        "pitch_deg": guide.pitch_deg,
        "filled_pixels": guide.filled_pixels,
        "ascii_grid": guide.ascii_grid
    });
    if let Some(stamped) = stamped_layer_json {
        out["stamped_layer"] = stamped;
    }

    (ToolCallResult::json(&out), mutated)
}

// ---------------------------------------------------------------------------
// Local helpers
// ---------------------------------------------------------------------------

fn get_target_buffer(proj: &ProjectSession, args: &Value) -> Result<PixelBuffer, String> {
    let has_id = args.get("layer_id").is_some_and(|v| !v.is_null());
    let has_name = args.get("layer_name").is_some_and(|v| !v.is_null());
    if has_id || has_name {
        let id = resolve_layer_id(proj, args)?;
        let layer = proj
            .layers
            .layer(id)
            .ok_or_else(|| format!("layer {} not found", id.as_u64()))?;
        if layer.is_group {
            return Err(format!("layer '{}' is a group layer", layer.name));
        }
        Ok(layer.buffer.duplicate())
    } else {
        Ok(proj.layers.composite_layers(&proj.tile_palette))
    }
}

fn parse_single_char(s: &str) -> Result<char, String> {
    let mut chars = s.chars();
    let Some(ch) = chars.next() else {
        return Err("symbol key must not be empty".to_owned());
    };
    if chars.next().is_some() {
        return Err(format!("invalid symbol '{s}': must be a single character"));
    }
    Ok(ch)
}

fn parse_region_coords(
    val: Option<&Value>,
    default_origin: bool,
) -> Result<Option<(i32, i32)>, String> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(if default_origin { Some((0, 0)) } else { None });
    };
    let Some(obj) = v.as_object() else {
        return Err("region must be an object { col, row }".to_owned());
    };
    let col = obj
        .get("col")
        .and_then(|c| c.as_u64())
        .ok_or_else(|| "region.col required (non-negative integer)".to_owned())? as i32;
    let row = obj
        .get("row")
        .and_then(|r| r.as_u64())
        .ok_or_else(|| "region.row required (non-negative integer)".to_owned())? as i32;
    Ok(Some((col, row)))
}

fn parse_nullable_string(val: &Value, field: &str) -> Result<Option<String>, String> {
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("'{field}' must be a string or null")),
    }
}

fn parse_allowed_palette_with_symbols(
    proj: &ProjectSession,
    val: Option<&Value>,
) -> Result<Option<Vec<Color>>, String> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(s) = v.as_str() {
        if s.eq_ignore_ascii_case("symbols") {
            let colors: Vec<Color> = proj
                .assist
                .palette_symbols
                .symbols
                .values()
                .map(|&[r, g, b, a]| Color::rgba(r, g, b, a))
                .collect();
            return Ok(Some(colors));
        }
    }
    parse_palette_arg(proj, Some(v))
}

fn has_any_opaque_pixel(buf: &PixelBuffer, rect: Rect2i) -> bool {
    let bounds = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let r = rect.intersection(bounds);
    if r.is_empty() {
        return false;
    }
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if buf.get_pixel_unchecked(x as usize, y as usize).a > 0 {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn stamp_voxel_guide_pixels(
    buf: &mut PixelBuffer,
    rows: &[Vec<Option<char>>],
    stamp_rect: Rect2i,
    ox: i32,
    oy: i32,
    clear_target: bool,
    custom_colors: &BTreeMap<char, Color>,
    project_symbols: &PaletteSymbolMap,
    pixels_written: &mut usize,
) {
    let bw = buf.width() as i32;
    let bh = buf.height() as i32;
    if clear_target {
        let x0 = stamp_rect.x.max(0);
        let y0 = stamp_rect.y.max(0);
        let x1 = stamp_rect.right().min(bw);
        let y1 = stamp_rect.bottom().min(bh);
        for y in y0..y1 {
            for x in x0..x1 {
                buf.set_pixel(x as usize, y as usize, Color::TRANSPARENT);
            }
        }
    }
    for (py, row) in rows.iter().enumerate() {
        let y = oy + py as i32;
        if y < 0 || y >= bh {
            continue;
        }
        for (px, cell) in row.iter().enumerate() {
            let Some(sym) = cell else {
                continue;
            };
            let x = ox + px as i32;
            if x < 0 || x >= bw {
                continue;
            }
            let color = resolve_voxel_symbol_color(*sym, custom_colors, project_symbols);
            buf.set_pixel(x as usize, y as usize, color);
            *pixels_written += 1;
        }
    }
}

fn resolve_voxel_symbol_color(
    sym: char,
    custom: &BTreeMap<char, Color>,
    project_symbols: &PaletteSymbolMap,
) -> Color {
    if let Some(&c) = custom.get(&sym) {
        return c;
    }
    if let Some([r, g, b, a]) = project_symbols.color_for_symbol(sym) {
        return Color::rgba(r, g, b, a);
    }
    let idx = (sym as usize) % VOXEL_FALLBACK_COLORS.len();
    let [r, g, b, a] = VOXEL_FALLBACK_COLORS[idx];
    Color::rgba(r, g, b, a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tilemap::TileSize;
    use crate::core::undo::CommandContext;
    use crate::mcp::protocol::ContentBlock;
    use crate::mcp::tools::{all_tool_defs, dispatch_tool};

    fn parse_result_json(res: &ToolCallResult) -> Value {
        assert!(!res.is_error, "expected ok tool result, got error: {:?}", res.content);
        let Some(ContentBlock::Text { text }) = res.content.first() else {
            panic!("expected text content block");
        };
        serde_json::from_str(text).expect("valid JSON tool output")
    }

    fn make_store(w: usize, h: usize, tw: u32, th: u32) -> ProjectStore {
        let mut store = ProjectStore::default();
        store.new_project("Test", w, h);
        store.current_mut().tile_size = TileSize::new(tw, th);
        store
    }

    #[test]
    fn all_thirteen_workflow_tools_registered() {
        let all = all_tool_defs();
        let expected = [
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
        ];
        assert_eq!(defs().len(), expected.len());
        for name in expected {
            assert!(
                all.iter().any(|d| d.name == name),
                "missing tool definition: {name}"
            );
        }
    }

    #[test]
    fn palette_symbols_set_validate_and_get() {
        let mut store = make_store(16, 16, 16, 16);

        let (res, mutated) = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({
                "symbols": {
                    "o": { "color": "#000000", "label": "kontur" },
                    "b": "#336699"
                }
            }),
        );
        assert!(mutated);
        let v = parse_result_json(&res);
        assert_eq!(v["count"], 2);
        assert_eq!(v["symbols"]["o"]["hex"], "#000000ff");
        assert_eq!(v["symbols"]["o"]["label"], "kontur");
        assert_eq!(v["symbols"]["b"]["hex"], "#336699ff");
        assert_eq!(v["transparent"], ".");
        assert_eq!(v["unknown"], "?");

        // Invalid symbols rejected atomically without corrupting state
        for bad in ["1", ".", "?", "ab"] {
            let (err, m) = dispatch_tool(
                &mut store,
                "palette_symbols_set",
                &json!({ "symbols": { bad: "#ffffff" } }),
            );
            assert!(err.is_error, "expected '{bad}' to be rejected");
            assert!(!m);
        }

        // Remove and verify
        let (res, m) = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({ "remove": ["b"] }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["count"], 1);
        assert!(v["symbols"].get("b").is_none());

        // Auto-populate from palette via palette_symbols_get
        let (res, m) = dispatch_tool(
            &mut store,
            "palette_symbols_get",
            &json!({ "auto_populate": true }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert!(v["count"].as_u64().unwrap() > 1);
    }

    #[test]
    fn landmarks_and_style_guide_crud() {
        let mut store = make_store(32, 16, 16, 16);

        let (res, m) = dispatch_tool(
            &mut store,
            "landmark_set",
            &json!({ "name": "neck", "x": 8, "y": 5, "note": "collar anchor" }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["region_key"], "0,0");
        assert_eq!(v["replaced"], false);

        // Upsert same name in default region
        let (res, m) = dispatch_tool(
            &mut store,
            "landmark_set",
            &json!({ "name": "neck", "x": 9, "y": 6 }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["replaced"], true);
        assert_eq!(v["total_in_region"], 1);

        // Get all & get filtered
        let (res, m) = dispatch_tool(&mut store, "landmark_get", &json!({}));
        assert!(!m);
        let v = parse_result_json(&res);
        assert_eq!(v["total_count"], 1);

        let (res, m) = dispatch_tool(
            &mut store,
            "landmark_delete",
            &json!({ "region": { "col": 0, "row": 0 }, "name": "neck" }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["removed"], true);
        assert!(store.current().assist.landmarks.is_empty());

        // Style guide set & get
        let (res, m) = dispatch_tool(
            &mut store,
            "style_guide_set",
            &json!({
                "light_dir": "top-left",
                "outline_px": 1,
                "object_specs": { "dog": "floppy ears, stub tail" },
                "progress": {
                    "region": { "col": 1, "row": 0 },
                    "status": "in_progress",
                    "notes": "shading next"
                }
            }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["style_guide"]["light_dir"], "top-left");
        assert_eq!(v["style_guide"]["outline_px"], 1);
        assert_eq!(v["style_guide"]["object_specs"]["dog"], "floppy ears, stub tail");
        assert_eq!(v["progress"]["1,0"]["status"], "in_progress");
        assert_eq!(v["progress"]["1,0"]["ready"], false);

        let (res, m) = dispatch_tool(&mut store, "style_guide_get", &json!({}));
        assert!(!m);
        let v = parse_result_json(&res);
        assert_eq!(v["style_guide"]["light_dir"], "top-left");
    }

    #[test]
    fn consistency_report_and_ready_check() {
        let mut store = make_store(32, 16, 16, 16);
        let c = Color::rgba(40, 80, 120, 255);

        // Draw symmetric 4x4 block in region (0,0) and mirrored in region (1,0)
        {
            let layer = store.current_mut().layers.active_layer_mut();
            for y in 6..10 {
                for x in 5..9 {
                    layer.buffer.set_pixel(x, y, c);
                    // Mirror x in 16-wide tile: mx = 15 - x
                    layer.buffer.set_pixel(16 + (15 - x), y, c);
                }
            }
        }

        // Consistency report with occupied-grid fallback and mirror_pairs
        let (res, m) = dispatch_tool(
            &mut store,
            "anim_consistency_report",
            &json!({
                "mirror_pairs": [[0, 1]],
                "mirror_exact_required": true
            }),
        );
        assert!(!m);
        let v = parse_result_json(&res);
        assert_eq!(v["passed"], true);
        assert_eq!(v["frames"].as_array().unwrap().len(), 2);
        assert_eq!(v["shared_colors"][0], "#285078ff");
        assert_eq!(v["mirror_checks"][0]["passed_exact"], true);

        // Register color in palette_symbols and run region_ready_check with "symbols"
        let _ = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({ "symbols": { "b": "#285078" } }),
        );
        let (res, m) = dispatch_tool(
            &mut store,
            "region_ready_check",
            &json!({
                "region": { "col": 0, "row": 0 },
                "allowed_palette": "symbols"
            }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["ready"], true);
        assert_eq!(v["progress_recorded"], true);
        assert_eq!(store.current().assist.progress["0,0"].ready, true);
        assert_eq!(store.current().assist.progress["0,0"].status, "ready");
    }

    #[test]
    fn checkpoint_save_list_restore_and_undo() {
        let mut store = make_store(16, 16, 16, 16);
        let red = Color::rgba(255, 0, 0, 255);
        let blue = Color::rgba(0, 0, 255, 255);
        let lid = store.current().layers.active_layer_id();

        store.current_mut().layers.layer_mut(lid).unwrap().buffer.set_pixel(2, 2, red);
        let (res, _) = dispatch_tool(&mut store, "checkpoint_save", &json!({ "name": "v1" }));
        let v = parse_result_json(&res);
        assert_eq!(v["overwritten"], false);

        let (res, _) = dispatch_tool(&mut store, "checkpoint_list", &json!({}));
        let v = parse_result_json(&res);
        assert_eq!(v["count"], 1);
        assert_eq!(v["checkpoints"][0]["name"], "v1");

        // Mutate canvas after checkpoint
        store.current_mut().layers.layer_mut(lid).unwrap().buffer.set_pixel(2, 2, blue);
        assert_eq!(
            store.current().layers.layer(lid).unwrap().buffer.get_pixel(2, 2),
            Some(blue)
        );

        // Restore (structure matches -> undoable!)
        let (res, m) = dispatch_tool(&mut store, "checkpoint_restore", &json!({ "name": "v1" }));
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["undoable"], true);
        assert_eq!(
            store.current().layers.layer(lid).unwrap().buffer.get_pixel(2, 2),
            Some(red)
        );

        // Undo the checkpoint restore -> back to blue!
        let proj = store.current_mut();
        let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
        assert!(proj.undo.undo(&mut ctx));
        assert_eq!(
            store.current().layers.layer(lid).unwrap().buffer.get_pixel(2, 2),
            Some(blue)
        );
    }

    #[test]
    fn render_voxel_guide_and_stamp_layer() {
        let mut store = make_store(32, 32, 16, 16);
        let (res, m) = dispatch_tool(
            &mut store,
            "render_voxel_guide",
            &json!({
                "model": {
                    "size": [8, 8, 8],
                    "primitives": [
                        { "kind": "box", "min": [2.0, 2.0, 2.0], "max": [6.0, 6.0, 6.0], "sym": "b" }
                    ]
                },
                "direction": "SE",
                "pitch_deg": 15.0,
                "region": { "col": 1, "row": 0 },
                "stamp_layer_name": "voxel_guide",
                "symbol_colors": { "b": "#aa5522" }
            }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["width"], 16);
        assert_eq!(v["height"], 16);
        assert_eq!(v["yaw_deg"], 45.0);
        assert!(v["filled_pixels"].as_u64().unwrap() > 0);
        assert_eq!(v["stamped_layer"]["layer_name"], "voxel_guide");
        assert_eq!(v["stamped_layer"]["created"], true);
        assert!(v["stamped_layer"]["pixels_written"].as_u64().unwrap() > 0);
        assert_eq!(v["stamped_layer"]["rect"]["x"], 16);

        // Single undo cleanly removes the newly created guide layer, and redo restores it with pixels!
        assert!(store.current().layers.iter().any(|l| l.name == "voxel_guide"));
        {
            let proj = store.current_mut();
            let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
            assert!(proj.undo.undo(&mut ctx));
        }
        assert!(
            !store.current().layers.iter().any(|l| l.name == "voxel_guide"),
            "single undo must remove newly created voxel guide layer"
        );
        {
            let proj = store.current_mut();
            let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
            assert!(proj.undo.redo(&mut ctx));
        }
        let restored = store
            .current()
            .layers
            .iter()
            .find(|l| l.name == "voxel_guide")
            .expect("redo must restore voxel_guide layer");
        let opaque_after_redo = (0..16)
            .flat_map(|y| (16..32).map(move |x| (x, y)))
            .filter(|&(x, y)| restored.buffer.get_pixel(x, y).is_some_and(|c| c.a > 0))
            .count();
        assert_eq!(
            opaque_after_redo as u64,
            v["stamped_layer"]["pixels_written"].as_u64().unwrap()
        );

        // Group layer name collision returns error without creating duplicate layer
        let _gid = store.current_mut().layers.add_group("guide_group");
        let layer_count_before = store.current().layers.len();
        let (err_res, err_m) = dispatch_tool(
            &mut store,
            "render_voxel_guide",
            &json!({
                "model": {
                    "size": [8, 8, 8],
                    "primitives": [
                        { "kind": "box", "min": [2.0, 2.0, 2.0], "max": [6.0, 6.0, 6.0], "sym": "b" }
                    ]
                },
                "stamp_layer_name": "guide_group"
            }),
        );
        assert!(err_res.is_error);
        assert!(!err_m);
        assert_eq!(store.current().layers.len(), layer_count_before);
    }

    #[test]
    fn palette_symbols_set_preserves_existing_label_on_plain_hex_update() {
        let mut store = make_store(16, 16, 16, 16);
        let (res, _) = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({
                "symbols": {
                    "o": { "color": "#111111", "label": "kontur" }
                }
            }),
        );
        let v = parse_result_json(&res);
        assert_eq!(v["symbols"]["o"]["label"], "kontur");

        // Update color with plain hex string -> label must be preserved
        let (res, m) = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({ "symbols": { "o": "#222222" } }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["symbols"]["o"]["hex"], "#222222ff");
        assert_eq!(v["symbols"]["o"]["label"], "kontur");

        // Explicit null clears the label
        let (res, m) = dispatch_tool(
            &mut store,
            "palette_symbols_set",
            &json!({ "symbols": { "o": { "color": "#333333", "label": null } } }),
        );
        assert!(m);
        let v = parse_result_json(&res);
        assert_eq!(v["symbols"]["o"]["hex"], "#333333ff");
        assert!(v["symbols"]["o"].get("label").is_none());
    }

    #[test]
    fn ready_check_and_consistency_validate_bad_arg_types() {
        let mut store = make_store(16, 16, 16, 16);

        let (err1, m1) = dispatch_tool(
            &mut store,
            "region_ready_check",
            &json!({ "reference_layer_name": 123 }),
        );
        assert!(err1.is_error);
        assert!(!m1);

        let (err2, m2) = dispatch_tool(
            &mut store,
            "region_ready_check",
            &json!({ "forbid_layer_name": true }),
        );
        assert!(err2.is_error);
        assert!(!m2);

        for bad_diff in [json!(-0.1), json!("0.5"), json!(1e300)] {
            let (err, m) = dispatch_tool(
                &mut store,
                "anim_consistency_report",
                &json!({ "max_area_ratio_diff": bad_diff }),
            );
            assert!(err.is_error, "expected {bad_diff} to be rejected");
            assert!(!m);
        }
    }

    #[test]
    fn checkpoint_restore_property_undo_noop_and_structure_mismatch_clears_undo() {
        use crate::core::model::BlendMode;

        let mut store = make_store(16, 16, 16, 16);
        let lid = store.current().layers.active_layer_id();

        let _ = dispatch_tool(&mut store, "checkpoint_save", &json!({ "name": "base" }));

        // Restoring with zero differences must NOT report undoable=true or push an empty command
        let (res_noop, _) =
            dispatch_tool(&mut store, "checkpoint_restore", &json!({ "name": "base" }));
        let v_noop = parse_result_json(&res_noop);
        assert_eq!(v_noop["undoable"], false);
        assert_eq!(v_noop["undo_cleared"], false);
        assert!(!store.current().undo.can_undo());

        // Mutate layer properties only (name, visible, opacity, blend)
        {
            let layers = &mut store.current_mut().layers;
            layers.set_name(lid, "Renamed");
            layers.set_visible(lid, false);
            layers.set_opacity(lid, 0.25);
            layers.set_blend(lid, BlendMode::Multiply);
        }
        let (res_props, _) =
            dispatch_tool(&mut store, "checkpoint_restore", &json!({ "name": "base" }));
        let v_props = parse_result_json(&res_props);
        assert_eq!(v_props["undoable"], true);
        assert_eq!(v_props["undo_cleared"], false);
        {
            let l = store.current().layers.layer(lid).unwrap();
            assert_eq!(l.name, "Layer 1");
            assert!(l.visible);
            assert_eq!(l.opacity, 1.0);
            assert_eq!(l.blend, BlendMode::Normal);
        }

        // Undo restores all four mutated layer properties in one step
        {
            let proj = store.current_mut();
            let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
            assert!(proj.undo.undo(&mut ctx));
        }
        {
            let l = store.current().layers.layer(lid).unwrap();
            assert_eq!(l.name, "Renamed");
            assert!(!l.visible);
            assert_eq!(l.opacity, 0.25);
            assert_eq!(l.blend, BlendMode::Multiply);
        }

        // Now change layer structure (add a new layer), ensure undo stack has an entry,
        // and restore -> structure mismatch clears undo stack and returns undo_cleared=true!
        let _ = dispatch_tool(&mut store, "layer_create", &json!({ "name": "extra" }));
        assert!(store.current().undo.can_undo());
        let (res_mismatch, _) =
            dispatch_tool(&mut store, "checkpoint_restore", &json!({ "name": "base" }));
        let v_mismatch = parse_result_json(&res_mismatch);
        assert_eq!(v_mismatch["undoable"], false);
        assert_eq!(v_mismatch["undo_cleared"], true);
        assert!(!store.current().undo.can_undo());
        assert!(!store.current().undo.can_redo());
    }

    #[test]
    fn checkpoint_byte_budget_evicts_oldest_and_keeps_newest() {
        let store = make_store(16, 16, 16, 16);
        // Each 16x16 RGBA checkpoint is 1024 bytes.
        let make_cp = |store: &ProjectStore, name: &str| {
            let p = store.current();
            ProjectCheckpoint {
                name: name.to_owned(),
                layers: p.layers.clone(),
                tile_size: p.tile_size,
                active_palette: p.active_palette,
                palettes: p.palettes.clone(),
                assist: p.assist.clone(),
            }
        };
        let mut cps = Vec::new();
        for i in 0..4 {
            let ow = push_checkpoint_with_budget(&mut cps, make_cp(&store, &format!("cp_{i}")), 32, 2048);
            assert!(!ow);
        }
        // Budget = 2048 bytes -> at most 2 checkpoints of 1024 bytes each, oldest evicted.
        assert_eq!(cps.len(), 2);
        assert_eq!(cps[0].name, "cp_2");
        assert_eq!(cps[1].name, "cp_3");

        // Even if a single checkpoint exceeds the budget, the newest checkpoint is always retained.
        let ow = push_checkpoint_with_budget(&mut cps, make_cp(&store, "huge"), 32, 512);
        assert!(!ow);
        assert_eq!(cps.len(), 1);
        assert_eq!(cps[0].name, "huge");

        // Real handle_checkpoint_save evicts oldest when exceeding MAX_CHECKPOINT_TOTAL_BYTES (256 MiB).
        // 4096x4096 x 1 layer = 64 MiB per checkpoint -> 5th save evicts the 1st, retaining 4 (256 MiB).
        let mut big_store = make_store(4096, 4096, 16, 16);
        for i in 0..5 {
            let (res, _) = dispatch_tool(&mut big_store, "checkpoint_save", &json!({ "name": format!("b{i}") }));
            assert!(!res.is_error);
        }
        assert_eq!(big_store.current().checkpoints.len(), 4);
        assert_eq!(big_store.current().checkpoints[0].name, "b1");
        assert_eq!(big_store.current().checkpoints[3].name, "b4");
    }

    #[test]
    fn anim_consistency_report_rejects_excessive_frames() {
        let mut store = make_store(16, 16, 8, 8);
        let regions: Vec<Value> = (0..=MAX_CONSISTENCY_FRAMES)
            .map(|_| json!({ "col": 0, "row": 0 }))
            .collect();
        let (res, _) = dispatch_tool(
            &mut store,
            "anim_consistency_report",
            &json!({ "regions": regions }),
        );
        assert!(res.is_error);
    }
}
