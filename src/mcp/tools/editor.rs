//! Editor history, camera, tool, and view control tools (`undo`, `redo`,
//! `history_info`, `camera_focus`, `tool_set`, `editor_set_options`).

use serde_json::{json, Value};

use crate::core::undo::CommandContext;
use crate::input::Tool;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "undo",
            description: "Undo one or more operations on the active project's undo stack.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "steps": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Number of undo steps (default: 1)." }
                }
            }),
        },
        ToolDef {
            name: "redo",
            description: "Redo one or more undone operations on the active project's undo stack.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "steps": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Number of redo steps (default: 1)." }
                }
            }),
        },
        ToolDef {
            name: "history_info",
            description: "Inspect the active project's undo/redo stack state.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "camera_focus",
            description: "Set the live viewport camera zoom percentage and/or pan offset so the user sees where you are working.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "zoom_percent": { "type": "integer", "minimum": 25, "maximum": 6400 },
                    "pan_x": { "type": "integer" },
                    "pan_y": { "type": "integer" }
                }
            }),
        },
        ToolDef {
            name: "tool_set",
            description: "Switch the active editor tool (Pencil, Eraser, Fill, Eyedropper, Fieldier, Tile, AnimationPlacer, Text) and optionally brush size.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string" },
                    "brush_size": { "type": "integer", "minimum": 1, "maximum": 64 }
                }
            }),
        },
        ToolDef {
            name: "editor_set_options",
            description: "Toggle live canvas view options such as tile grid visibility and onion skinning.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "grid_visible": { "type": "boolean" },
                    "onion_prev": { "type": "boolean" },
                    "onion_next": { "type": "boolean" },
                    "onion_behind": { "type": "boolean" },
                    "onion_layer_mode": { "type": "boolean" }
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
        "undo" => {
            let steps = args
                .get("steps")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 100);
            let proj = store.current_mut();
            let mut done = 0u64;
            for _ in 0..steps {
                let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
                if proj.undo.undo(&mut ctx) {
                    done += 1;
                } else {
                    break;
                }
            }
            if done > 0 {
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({
                    "undone": done,
                    "can_undo": proj.undo.can_undo(),
                    "can_redo": proj.undo.can_redo(),
                    "top_undo": proj.undo.top_undo_name()
                })),
                done > 0,
            ))
        }
        "redo" => {
            let steps = args
                .get("steps")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 100);
            let proj = store.current_mut();
            let mut done = 0u64;
            for _ in 0..steps {
                let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
                if proj.undo.redo(&mut ctx) {
                    done += 1;
                } else {
                    break;
                }
            }
            if done > 0 {
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({
                    "redone": done,
                    "can_undo": proj.undo.can_undo(),
                    "can_redo": proj.undo.can_redo(),
                    "top_undo": proj.undo.top_undo_name()
                })),
                done > 0,
            ))
        }
        "history_info" => {
            let proj = store.current();
            Some((
                ToolCallResult::json(&json!({
                    "can_undo": proj.undo.can_undo(),
                    "can_redo": proj.undo.can_redo(),
                    "undo_count": proj.undo.undo_len(),
                    "redo_count": proj.undo.redo_len(),
                    "top_undo": proj.undo.top_undo_name(),
                    "top_redo": proj.undo.peek_redo().map(|c| c.name())
                })),
                false,
            ))
        }
        "camera_focus" => {
            let proj = store.current_mut();
            if let Some(z) = args.get("zoom_percent").and_then(|v| v.as_u64()) {
                proj.camera.set_zoom_percent(z as u32);
            }
            if args.get("pan_x").is_some() || args.get("pan_y").is_some() {
                let (cur_x, cur_y) = proj.camera.pan();
                let px = args
                    .get("pan_x")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as i32)
                    .unwrap_or(cur_x);
                let py = args
                    .get("pan_y")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as i32)
                    .unwrap_or(cur_y);
                proj.camera.set_pan(px, py);
            }
            Some((
                ToolCallResult::json(&json!({
                    "zoom_percent": proj.camera.zoom_percent(),
                    "pan": [proj.camera.pan().0, proj.camera.pan().1]
                })),
                true,
            ))
        }
        "tool_set" => {
            let proj = store.current_mut();
            if let Some(t) = args.get("tool").and_then(|v| v.as_str()) {
                let parsed = match t.to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
                    "pencil" | "pen" | "brush" => Tool::Pencil,
                    "eraser" => Tool::Eraser,
                    "fill" | "bucket" => Tool::Fill,
                    "eyedropper" | "picker" => Tool::Eyedropper,
                    "fieldier" | "select" | "selection" | "marquee" => Tool::Fieldier,
                    "tile" | "tileplacer" => Tool::Tile,
                    "animationplacer" | "anim" => Tool::AnimationPlacer,
                    "text" => Tool::Text,
                    other => {
                        return Some((
                            ToolCallResult::error(format!("unknown tool: '{other}'")),
                            false,
                        ))
                    }
                };
                proj.tool_state.select_tool(parsed);
            }
            if let Some(sz) = args.get("brush_size").and_then(|v| v.as_u64()) {
                let sz = sz.clamp(1, 64) as u8;
                let active = proj.tool_state.tool();
                proj.draw_settings_mut(active).size = sz;
            }
            Some((
                ToolCallResult::json(&json!({
                    "active_tool": format!("{:?}", proj.tool_state.tool()),
                    "brush_size": proj.draw_settings(proj.tool_state.tool()).size
                })),
                true,
            ))
        }
        "editor_set_options" => {
            let proj = store.current_mut();
            if let Some(v) = args.get("grid_visible").and_then(|v| v.as_bool()) {
                proj.grid_visible = v;
            }
            if let Some(v) = args.get("onion_prev").and_then(|v| v.as_bool()) {
                proj.onion_prev = v;
            }
            if let Some(v) = args.get("onion_next").and_then(|v| v.as_bool()) {
                proj.onion_next = v;
            }
            if let Some(v) = args.get("onion_behind").and_then(|v| v.as_bool()) {
                proj.onion_behind = v;
            }
            if let Some(v) = args.get("onion_layer_mode").and_then(|v| v.as_bool()) {
                proj.onion_layer_mode = v;
            }
            Some((
                ToolCallResult::json(&json!({
                    "grid_visible": proj.grid_visible,
                    "onion_prev": proj.onion_prev,
                    "onion_next": proj.onion_next,
                    "onion_behind": proj.onion_behind,
                    "onion_layer_mode": proj.onion_layer_mode
                })),
                true,
            ))
        }
        _ => None,
    }
}
