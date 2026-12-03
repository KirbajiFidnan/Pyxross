//! Tile palette and tilemap placement/editing MCP tools (`tile_*`).

use serde_json::{json, Value};

use crate::core::math::Rect2i;
use crate::core::tile_edit::{bake_all_tiles, re_stamp_tile_instances};
use crate::core::tilemap::{Tile, TileCell, TileId, TileMap};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{parse_color, resolve_layer_id};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "tile_palette_list",
            description: "List all tiles in the project's Tile Palette with their IDs and dimensions.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "tile_create",
            description: "Create a new tile in the Tile Palette by sampling a cell/rect from the active layer (or blank if no rect given).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer", "description": "Optional top-left pixel x to sample from layer." },
                    "y": { "type": "integer", "description": "Optional top-left pixel y to sample from layer." }
                }
            }),
        },
        ToolDef {
            name: "tile_place",
            description: "Place a tile from the Tile Palette onto a grid cell (col, row) of the target layer with optional 90-degree rotation (0..3) and flip_x/flip_y. Creates a tilemap on the layer if it doesn't have one yet.",
            input_schema: json!({
                "type": "object",
                "required": ["tile_id", "col", "row"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "tile_id": { "type": "integer" },
                    "col": { "type": "integer", "minimum": 0 },
                    "row": { "type": "integer", "minimum": 0 },
                    "rotation": { "type": "integer", "minimum": 0, "maximum": 3, "description": "90-degree CW steps (0..3, default: 0)." },
                    "flip_x": { "type": "boolean" },
                    "flip_y": { "type": "boolean" }
                }
            }),
        },
        ToolDef {
            name: "tile_edit_pixels",
            description: "Edit pixels directly on a Tile Palette tile and live-propagate (re-stamp) the change to every placed instance across all layers.",
            input_schema: json!({
                "type": "object",
                "required": ["tile_id", "pixels"],
                "properties": {
                    "tile_id": { "type": "integer" },
                    "pixels": {
                        "type": "array",
                        "items": { "type": "array", "minItems": 3, "maxItems": 3 },
                        "description": "Array of [x, y, color] local to the tile (0..w, 0..h)."
                    }
                }
            }),
        },
        ToolDef {
            name: "tile_delete",
            description: "Remove a tile from the Tile Palette by tile_id.",
            input_schema: json!({
                "type": "object",
                "required": ["tile_id"],
                "properties": {
                    "tile_id": { "type": "integer" }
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
        "tile_palette_list" => {
            let proj = store.current();
            let tiles: Vec<Value> = proj
                .tile_palette
                .tiles
                .iter()
                .map(|t| {
                    json!({
                        "id": t.id.0,
                        "width": t.w,
                        "height": t.h
                    })
                })
                .collect();
            Some((
                ToolCallResult::json(&json!({
                    "tile_size": { "width": proj.tile_size.w, "height": proj.tile_size.h },
                    "selected": proj.tile_palette.selected.map(|id| id.0),
                    "tiles": tiles
                })),
                false,
            ))
        }
        "tile_create" => {
            let proj = store.current_mut();
            let tw = proj.tile_size.w.max(1);
            let th = proj.tile_size.h.max(1);
            let pixels = if let (Some(x), Some(y)) = (
                args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
            ) {
                let lid = match resolve_layer_id(proj, args) {
                    Ok(id) => id,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                };
                let rect = Rect2i::new(x, y, tw as i32, th as i32);
                proj.layers
                    .layer(lid)
                    .and_then(|l| l.buffer.export_region(rect, None))
                    .unwrap_or_else(|| vec![0u8; (tw * th * 4) as usize])
            } else {
                vec![0u8; (tw * th * 4) as usize]
            };

            let tile = Tile {
                id: TileId(0),
                w: tw as u16,
                h: th as u16,
                pixels,
            };
            let id = proj.tile_palette.add(tile);
            proj.tile_palette.select(id);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "tile_id": id.0,
                    "width": tw,
                    "height": th
                })),
                true,
            ))
        }
        "tile_place" => {
            let (Some(tid_raw), Some(col), Some(row)) = (
                args.get("tile_id").and_then(|v| v.as_u64()),
                args.get("col").and_then(|v| v.as_u64()).map(|v| v as u32),
                args.get("row").and_then(|v| v.as_u64()).map(|v| v as u32),
            ) else {
                return Some((ToolCallResult::error("tile_id, col, row required"), false));
            };
            let tid = TileId(tid_raw);
            let rot = args.get("rotation").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
            let flip_x = args.get("flip_x").and_then(|v| v.as_bool()).unwrap_or(false);
            let flip_y = args.get("flip_y").and_then(|v| v.as_bool()).unwrap_or(false);

            let proj = store.current_mut();
            if proj.tile_palette.get(tid).is_none() {
                return Some((
                    ToolCallResult::error(format!("tile_id {tid_raw} not found in tile palette")),
                    false,
                ));
            }
            let lid = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let (cw, ch) = proj.layers.canvas_size();
            let ts = proj.tile_size;
            let cols = (cw as u32).div_ceil(ts.w.max(1));
            let rows = (ch as u32).div_ceil(ts.h.max(1));

            let mut cell = TileCell::new(tid);
            cell.set_rotation(rot);
            cell.flip_x = flip_x;
            cell.flip_y = flip_y;

            if let Some(layer) = proj.layers.layer_mut(lid) {
                if layer.is_group || layer.locked {
                    return Some((
                        ToolCallResult::error("target layer is a group or locked"),
                        false,
                    ));
                }
                let tm = layer
                    .tilemap
                    .get_or_insert_with(|| TileMap::new(ts, cols, rows));
                tm.set_cell((col, row), Some(cell));
            } else {
                return Some((ToolCallResult::error("layer not found"), false));
            }
            bake_all_tiles(&mut proj.layers, &proj.tile_palette);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "placed": true,
                    "tile_id": tid_raw,
                    "col": col,
                    "row": row
                })),
                true,
            ))
        }
        "tile_edit_pixels" => {
            let Some(tid_raw) = args.get("tile_id").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("tile_id required"), false));
            };
            let Some(items) = args.get("pixels").and_then(|v| v.as_array()) else {
                return Some((ToolCallResult::error("pixels array required"), false));
            };
            let tid = TileId(tid_raw);
            let proj = store.current_mut();
            let Some(tile) = proj.tile_palette.get_mut(tid) else {
                return Some((ToolCallResult::error(format!("tile_id {tid_raw} not found")), false));
            };
            let (tw, th) = (tile.w as usize, tile.h as usize);
            let mut edited = 0usize;
            for item in items {
                let Some(arr) = item.as_array() else { continue };
                if arr.len() < 3 { continue; }
                let (Some(x), Some(y)) = (
                    arr[0].as_u64().map(|v| v as usize),
                    arr[1].as_u64().map(|v| v as usize),
                ) else { continue };
                if x >= tw || y >= th { continue; }
                if let Ok(c) = parse_color(&arr[2]) {
                    let idx = (y * tw + x) * 4;
                    if idx + 4 <= tile.pixels.len() {
                        tile.pixels[idx] = c.r;
                        tile.pixels[idx + 1] = c.g;
                        tile.pixels[idx + 2] = c.b;
                        tile.pixels[idx + 3] = c.a;
                        edited += 1;
                    }
                }
            }
            re_stamp_tile_instances(&mut proj.layers, &proj.tile_palette, &[tid]);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "tile_id": tid_raw,
                    "edited_pixels": edited
                })),
                edited > 0,
            ))
        }
        "tile_delete" => {
            let Some(tid_raw) = args.get("tile_id").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("tile_id required"), false));
            };
            let proj = store.current_mut();
            let ok = proj.tile_palette.remove(TileId(tid_raw));
            if ok {
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({ "deleted": ok, "tile_id": tid_raw })),
                ok,
            ))
        }
        _ => None,
    }
}
