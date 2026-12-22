//! Selection, clipboard, and pixel-art transform MCP tools (`selection_*`, `transform_*`).

use serde_json::{json, Value};

use crate::core::assist::constraints::EditConstraints;
use crate::core::brush::blend_over_pixel;
use crate::core::clipboard::ClipboardRegion;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::model::LayerId;
use crate::core::select::{
    delete_selected_command, flip_selected_command, move_selection_to_command, Selection,
};
use crate::core::selection_ops::{lasso_shape, magic_wand_shape};
use crate::core::transform::{
    flip_h, flip_v, rotate_with, rotated_bounds, scale_nn, TransformAlgorithm,
};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{
    assist, edit_layer_region_undoable, parse_region_or_rect, resolve_layer_id,
};
use crate::ui::project::{ProjectSession, ProjectStore};

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "selection_rect",
            description: "Set a rectangular selection on the active layer.",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y", "width", "height"],
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        ToolDef {
            name: "selection_magic_wand",
            description: "Select a contiguous region of similar-colored pixels starting from (x, y).",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y"],
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "tolerance": { "type": "integer", "minimum": 0, "maximum": 255 },
                    "contiguous": { "type": "boolean", "description": "Default: true." }
                }
            }),
        },
        ToolDef {
            name: "selection_lasso",
            description: "Select pixels inside a freeform polygon defined by [[x, y], ...].",
            input_schema: json!({
                "type": "object",
                "required": ["points"],
                "properties": {
                    "points": { "type": "array", "items": { "type": "array", "minItems": 2, "maxItems": 2 }, "minItems": 3 }
                }
            }),
        },
        ToolDef {
            name: "selection_all",
            description: "Select the entire canvas.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "selection_clear",
            description: "Clear (deselect) the current selection.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "selection_copy",
            description: "Copy the currently selected pixels into the project clipboard.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "selection_cut",
            description: "Cut (copy + clear) the currently selected pixels (undoable).",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "selection_paste",
            description: "Paste the project clipboard onto the active layer at (x, y) (undoable).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "x": { "type": "integer", "description": "Destination x (default: 0)." },
                    "y": { "type": "integer", "description": "Destination y (default: 0)." },
                    "blend": { "type": "boolean", "description": "Alpha-composite over layer (default: true)." }
                }
            }),
        },
        ToolDef {
            name: "selection_move",
            description: "Move the currently selected pixels by (dx, dy) on the active layer (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["dx", "dy"],
                "properties": {
                    "dx": { "type": "integer" },
                    "dy": { "type": "integer" }
                }
            }),
        },
        ToolDef {
            name: "selection_flip",
            description: "Flip the currently selected pixels horizontally or vertically (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["axis"],
                "properties": {
                    "axis": { "type": "string", "enum": ["horizontal", "vertical"] }
                }
            }),
        },
        ToolDef {
            name: "transform_rotate",
            description: "Rotate a rectangular region (or the active selection) by `angle_deg` degrees clockwise using Pyxross's pixel-art rotation algorithms (rotsprite, cleanedge, rotxel, pyxrot) and commit back to the layer (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["angle_deg"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "angle_deg": { "type": "number", "description": "Clockwise rotation angle in degrees." },
                    "algorithm": { "type": "string", "enum": ["rotsprite", "cleanedge", "rotxel", "pyxrot"], "description": "Default: rotsprite." },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        },
                        "description": "Optional source rect; defaults to active selection or full canvas."
                    }
                }
            }),
        },
        ToolDef {
            name: "transform_scale",
            description: "Nearest-neighbor scale a rectangular region (or active selection) to (target_width, target_height) and commit back to the layer (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["target_width", "target_height"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "target_width": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "target_height": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "region_copy",
            description: "Copy pixels from a source region/rect (from a specified layer or composite) with optional flip, rotation, offset (dx, dy), blending, clearing, and atomic EditConstraints into a destination layer/region in a single undoable step.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "src_region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "src_rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "src_layer_id": { "type": "integer" },
                    "src_layer_name": { "type": "string" },
                    "dst_region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "dst_rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "dst_layer_id": { "type": "integer" },
                    "dst_layer_name": { "type": "string" },
                    "dx": { "type": "integer", "description": "Horizontal pixel offset applied to dst_rect (default: 0)." },
                    "dy": { "type": "integer", "description": "Vertical pixel offset applied to dst_rect (default: 0)." },
                    "flip": { "type": "string", "enum": ["none", "horizontal", "vertical", "both"], "description": "Optional axis flip applied before rotation (default: 'none')." },
                    "rotate_deg": { "type": "number", "description": "Optional clockwise rotation in degrees (default: 0.0)." },
                    "algorithm": { "type": "string", "enum": ["rotsprite", "cleanedge", "rotxel", "pyxrot", "nearest"], "description": "Rotation algorithm (default: 'rotsprite')." },
                    "blend": { "type": "boolean", "description": "Alpha-composite over destination pixels (default: true). When false, overwrites destination including transparency." },
                    "clear_dst": { "type": "boolean", "description": "Clear destination region before writing (default: false)." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" },
                    "constraints": { "type": "object", "description": "Optional nested EditConstraints object." },
                    "reject_on_clip": { "type": "boolean", "description": "If true and any attempted pixel write is clipped/blocked, abort without modifying the canvas and return an error (default: false)." },
                    "dry_run": { "type": "boolean", "description": "Simulate on a cloned buffer without modifying the project or undo stack (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "region_mirror",
            description: "Mirror pixels from a source region/rect across a horizontal or vertical axis directly into a destination region/rect in a single undoable step, respecting optional EditConstraints.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "src_region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "src_rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "dst_region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "dst_rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "src_layer_id": { "type": "integer" },
                    "src_layer_name": { "type": "string" },
                    "axis": { "type": "string", "enum": ["horizontal", "vertical"], "description": "Mirror axis (default: 'horizontal')." },
                    "clear_dst": { "type": "boolean", "description": "Clear destination region before writing (default: true)." },
                    "blend": { "type": "boolean", "description": "Alpha-composite over destination pixels (default: false)." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" },
                    "constraints": { "type": "object", "description": "Optional nested EditConstraints object." },
                    "reject_on_clip": { "type": "boolean", "description": "If true and any attempted pixel write is clipped/blocked, abort without modifying the canvas and return an error (default: false)." },
                    "dry_run": { "type": "boolean", "description": "Simulate on a cloned buffer without modifying the project or undo stack (default: false)." }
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
        "selection_rect" => {
            let (Some(x), Some(y), Some(w), Some(h)) = (
                args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("width").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("height").and_then(|v| v.as_i64()).map(|v| v as i32),
            ) else {
                return Some((ToolCallResult::error("x, y, width, height required"), false));
            };
            let proj = store.current_mut();
            let rect = Rect2i::new(x, y, w, h);
            let sel = Selection::capture(&proj.layers.active_layer().buffer, rect);
            proj.selection = sel;
            match &proj.selection {
                Some(s) => {
                    let r = s.rect();
                    Some((
                        ToolCallResult::json(&json!({
                            "selected": true,
                            "rect": { "x": r.x, "y": r.y, "width": r.w, "height": r.h },
                            "pixel_count": s.pixel_count()
                        })),
                        true,
                    ))
                }
                None => Some((ToolCallResult::error("selection outside canvas"), false)),
            }
        }
        "selection_magic_wand" => {
            let (Some(x), Some(y)) = (
                args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
            ) else {
                return Some((ToolCallResult::error("x and y required"), false));
            };
            let tol = args
                .get("tolerance")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(255) as u8;
            let contiguous = args
                .get("contiguous")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let proj = store.current_mut();
            let buf = &proj.layers.active_layer().buffer;
            let shape = magic_wand_shape(buf, (x, y), tol, contiguous, None);
            match shape.and_then(|(rect, mask)| Selection::capture_mask(buf, rect, mask)) {
                Some(s) => {
                    let r = s.rect();
                    let count = s.pixel_count();
                    proj.selection = Some(s);
                    Some((
                        ToolCallResult::json(&json!({
                            "selected": true,
                            "rect": { "x": r.x, "y": r.y, "width": r.w, "height": r.h },
                            "pixel_count": count
                        })),
                        true,
                    ))
                }
                None => Some((
                    ToolCallResult::json(&json!({ "selected": false, "pixel_count": 0 })),
                    false,
                )),
            }
        }
        "selection_lasso" => {
            let Some(pts_val) = args.get("points").and_then(|v| v.as_array()) else {
                return Some((ToolCallResult::error("points array required"), false));
            };
            let mut pts = Vec::with_capacity(pts_val.len());
            for p in pts_val {
                let Some(a) = p.as_array() else {
                    return Some((ToolCallResult::error("point must be [x, y]"), false));
                };
                let (Some(px), Some(py)) = (
                    a.first().and_then(|v| v.as_i64()).map(|v| v as i32),
                    a.get(1).and_then(|v| v.as_i64()).map(|v| v as i32),
                ) else {
                    return Some((ToolCallResult::error("invalid point"), false));
                };
                pts.push((px, py));
            }
            let proj = store.current_mut();
            let buf = &proj.layers.active_layer().buffer;
            match lasso_shape(buf, &pts)
                .and_then(|(rect, mask)| Selection::capture_mask(buf, rect, mask))
            {
                Some(s) => {
                    let r = s.rect();
                    let count = s.pixel_count();
                    proj.selection = Some(s);
                    Some((
                        ToolCallResult::json(&json!({
                            "selected": true,
                            "rect": { "x": r.x, "y": r.y, "width": r.w, "height": r.h },
                            "pixel_count": count
                        })),
                        true,
                    ))
                }
                None => Some((
                    ToolCallResult::json(&json!({ "selected": false, "pixel_count": 0 })),
                    false,
                )),
            }
        }
        "selection_all" => {
            let proj = store.current_mut();
            let (w, h) = proj.layers.canvas_size();
            let rect = Rect2i::new(0, 0, w as i32, h as i32);
            proj.selection = Selection::capture(&proj.layers.active_layer().buffer, rect);
            Some((
                ToolCallResult::json(&json!({ "selected": true, "width": w, "height": h })),
                true,
            ))
        }
        "selection_clear" => {
            let proj = store.current_mut();
            let had = proj.selection.take().is_some();
            Some((ToolCallResult::json(&json!({ "cleared": had })), had))
        }
        "selection_copy" => {
            let proj = store.current_mut();
            let Some(sel) = proj.selection.as_ref() else {
                return Some((ToolCallResult::error("no active selection"), false));
            };
            let buf = &proj.layers.active_layer().buffer;
            let clip = if let Some(mask) = sel.mask() {
                ClipboardRegion::from_pixel_buffer_masked(buf, sel.rect(), mask)
            } else {
                ClipboardRegion::from_pixel_buffer_region(buf, sel.rect())
            };
            match clip {
                Some(c) => {
                    let (w, h) = (c.width(), c.height());
                    proj.clipboard = Some(c);
                    Some((
                        ToolCallResult::json(&json!({ "copied": true, "width": w, "height": h })),
                        false,
                    ))
                }
                None => Some((ToolCallResult::error("failed to copy selection"), false)),
            }
        }
        "selection_cut" => {
            let proj = store.current_mut();
            let Some(sel) = proj.selection.clone() else {
                return Some((ToolCallResult::error("no active selection"), false));
            };
            let lid = proj.layers.active_layer_id();
            let clip = {
                let buf = &proj.layers.active_layer().buffer;
                if let Some(mask) = sel.mask() {
                    ClipboardRegion::from_pixel_buffer_masked(buf, sel.rect(), mask)
                } else {
                    ClipboardRegion::from_pixel_buffer_region(buf, sel.rect())
                }
            };
            proj.clipboard = clip;
            let cmd = delete_selected_command(&sel, lid, &mut proj.layers.active_layer_mut().buffer);
            if let Some(c) = cmd {
                proj.undo.push(Box::new(c));
                proj.mark_dirty();
                Some((ToolCallResult::json(&json!({ "cut": true })), true))
            } else {
                Some((ToolCallResult::json(&json!({ "cut": false })), false))
            }
        }
        "selection_paste" => {
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let blend = args.get("blend").and_then(|v| v.as_bool()).unwrap_or(true);
            let proj = store.current_mut();
            let Some(clip) = proj.clipboard.clone() else {
                return Some((ToolCallResult::error("clipboard is empty"), false));
            };
            let lid = proj.layers.active_layer_id();
            let region = Rect2i::new(x, y, clip.width() as i32, clip.height() as i32);
            match edit_layer_region_undoable(proj, lid, region, "MCP Paste", |buf| {
                let (cw, ch) = (buf.width() as i32, buf.height() as i32);
                for sy in 0..clip.height() {
                    let ty = y + sy as i32;
                    if ty < 0 || ty >= ch {
                        continue;
                    }
                    for sx in 0..clip.width() {
                        let tx = x + sx as i32;
                        if tx < 0 || tx >= cw {
                            continue;
                        }
                        if let Some(src) = clip.get_pixel(sx, sy) {
                            if blend {
                                if src.a == 0 {
                                    continue;
                                }
                                let dst = buf.get_pixel(tx as usize, ty as usize).unwrap_or_default();
                                buf.set_pixel(tx as usize, ty as usize, blend_over_pixel(dst, src));
                            } else {
                                buf.set_pixel(tx as usize, ty as usize, src);
                            }
                        }
                    }
                }
            }) {
                Ok(changed) => Some((
                    ToolCallResult::json(&json!({
                        "pasted": true,
                        "x": x,
                        "y": y,
                        "width": clip.width(),
                        "height": clip.height(),
                        "changed": changed
                    })),
                    changed,
                )),
                Err(e) => Some((ToolCallResult::error(e), false)),
            }
        }
        "selection_move" => {
            let (Some(dx), Some(dy)) = (
                args.get("dx").and_then(|v| v.as_i64()).map(|v| v as i32),
                args.get("dy").and_then(|v| v.as_i64()).map(|v| v as i32),
            ) else {
                return Some((ToolCallResult::error("dx and dy required"), false));
            };
            let proj = store.current_mut();
            let Some(sel) = proj.selection.clone() else {
                return Some((ToolCallResult::error("no active selection"), false));
            };
            let lid = proj.layers.active_layer_id();
            let dest = sel.destination(dx, dy);
            let cmd = move_selection_to_command(
                &sel,
                dest,
                lid,
                &mut proj.layers.active_layer_mut().buffer,
            );
            if let Some(c) = cmd {
                proj.undo.push(Box::new(c));
                proj.selection = sel.translated_to(dx, dy, &proj.layers.active_layer().buffer);
                proj.mark_dirty();
                Some((ToolCallResult::json(&json!({ "moved": true, "dx": dx, "dy": dy })), true))
            } else {
                Some((ToolCallResult::json(&json!({ "moved": false })), false))
            }
        }
        "selection_flip" => {
            let axis = args
                .get("axis")
                .and_then(|v| v.as_str())
                .unwrap_or("horizontal");
            let horizontal = !axis.eq_ignore_ascii_case("vertical");
            let proj = store.current_mut();
            let Some(sel) = proj.selection.clone() else {
                return Some((ToolCallResult::error("no active selection"), false));
            };
            let lid = proj.layers.active_layer_id();
            let cmd = flip_selected_command(
                &sel,
                horizontal,
                lid,
                &mut proj.layers.active_layer_mut().buffer,
            );
            if let Some(c) = cmd {
                let (bbox, mask) = sel.mirrored_shape(horizontal);
                proj.selection =
                    Selection::capture_mask(&proj.layers.active_layer().buffer, bbox, mask);
                proj.undo.push(Box::new(c));
                proj.mark_dirty();
                Some((ToolCallResult::json(&json!({ "flipped": true, "horizontal": horizontal })), true))
            } else {
                Some((ToolCallResult::json(&json!({ "flipped": false })), false))
            }
        }
        "transform_rotate" => {
            let Some(angle) = args.get("angle_deg").and_then(|v| v.as_f64()) else {
                return Some((ToolCallResult::error("angle_deg is required"), false));
            };
            let alg = match args
                .get("algorithm")
                .and_then(|v| v.as_str())
                .unwrap_or("rotsprite")
                .to_ascii_lowercase()
                .as_str()
            {
                "cleanedge" => TransformAlgorithm::CleanEdge,
                "rotxel" => TransformAlgorithm::Rotxel,
                "pyxrot" => TransformAlgorithm::PyxRot,
                _ => TransformAlgorithm::RotSprite,
            };
            let proj = store.current_mut();
            let lid = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let (cw, ch) = proj.layers.canvas_size();
            let src_rect = if args.get("rect").is_some() {
                match crate::mcp::tools::parse_optional_rect(args, "rect", cw, ch) {
                    Ok(r) => r,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                }
            } else if let Some(sel) = &proj.selection {
                sel.rect()
            } else {
                Rect2i::new(0, 0, cw as i32, ch as i32)
            };

            let src_bytes = {
                let Some(layer) = proj.layers.layer(lid) else {
                    return Some((ToolCallResult::error("layer not found"), false));
                };
                match layer.buffer.export_region(src_rect, None) {
                    Some(b) => b,
                    None => return Some((ToolCallResult::error("failed to read source rect"), false)),
                }
            };
            let (rot_bytes, rw, rh) = rotate_with(
                &src_bytes,
                src_rect.w as usize,
                src_rect.h as usize,
                angle as f32,
                alg,
            );
            if rw == 0 || rh == 0 {
                return Some((ToolCallResult::error("rotation produced empty buffer"), false));
            }
            let cx = src_rect.x + src_rect.w / 2;
            let cy = src_rect.y + src_rect.h / 2;
            let dst_x = cx - (rw as i32) / 2;
            let dst_y = cy - (rh as i32) / 2;
            let dst_rect = Rect2i::new(dst_x, dst_y, rw as i32, rh as i32);
            let min_x = src_rect.x.min(dst_rect.x);
            let min_y = src_rect.y.min(dst_rect.y);
            let max_x = (src_rect.x + src_rect.w).max(dst_rect.x + dst_rect.w);
            let max_y = (src_rect.y + src_rect.h).max(dst_rect.y + dst_rect.h);
            let affected = Rect2i::new(min_x, min_y, max_x - min_x, max_y - min_y);

            match edit_layer_region_undoable(proj, lid, affected, "MCP Rotate", |buf| {
                let (bw, bh) = (buf.width() as i32, buf.height() as i32);
                // Clear source rect first
                for py in src_rect.y..(src_rect.y + src_rect.h) {
                    if py < 0 || py >= bh {
                        continue;
                    }
                    for px in src_rect.x..(src_rect.x + src_rect.w) {
                        if px >= 0 && px < bw {
                            buf.set_pixel(px as usize, py as usize, Color::TRANSPARENT);
                        }
                    }
                }
                // Stamp rotated pixels centered over source rect
                for sy in 0..rh {
                    let ty = dst_y + sy as i32;
                    if ty < 0 || ty >= bh {
                        continue;
                    }
                    for sx in 0..rw {
                        let tx = dst_x + sx as i32;
                        if tx < 0 || tx >= bw {
                            continue;
                        }
                        let idx = (sy * rw + sx) * 4;
                        let c = Color::rgba(
                            rot_bytes[idx],
                            rot_bytes[idx + 1],
                            rot_bytes[idx + 2],
                            rot_bytes[idx + 3],
                        );
                        if c.a > 0 {
                            let dst = buf.get_pixel(tx as usize, ty as usize).unwrap_or_default();
                            buf.set_pixel(tx as usize, ty as usize, blend_over_pixel(dst, c));
                        }
                    }
                }
            }) {
                Ok(changed) => Some((
                    ToolCallResult::json(&json!({
                        "rotated": true,
                        "angle_deg": angle,
                        "output_rect": { "x": dst_x, "y": dst_y, "width": rw, "height": rh },
                        "changed": changed
                    })),
                    changed,
                )),
                Err(e) => Some((ToolCallResult::error(e), false)),
            }
        }
        "transform_scale" => {
            let (Some(tw), Some(th)) = (
                args.get("target_width").and_then(|v| v.as_u64()).map(|v| v as usize),
                args.get("target_height").and_then(|v| v.as_u64()).map(|v| v as usize),
            ) else {
                return Some((
                    ToolCallResult::error("target_width and target_height required"),
                    false,
                ));
            };
            if tw == 0 || th == 0 || tw > 4096 || th > 4096 {
                return Some((ToolCallResult::error("target dimensions must be 1..=4096"), false));
            }
            let proj = store.current_mut();
            let lid = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let (cw, ch) = proj.layers.canvas_size();
            let src_rect = if args.get("rect").is_some() {
                match crate::mcp::tools::parse_optional_rect(args, "rect", cw, ch) {
                    Ok(r) => r,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                }
            } else if let Some(sel) = &proj.selection {
                sel.rect()
            } else {
                Rect2i::new(0, 0, cw as i32, ch as i32)
            };

            let src_bytes = {
                let Some(layer) = proj.layers.layer(lid) else {
                    return Some((ToolCallResult::error("layer not found"), false));
                };
                match layer.buffer.export_region(src_rect, None) {
                    Some(b) => b,
                    None => return Some((ToolCallResult::error("failed to read source rect"), false)),
                }
            };
            let scaled = scale_nn(&src_bytes, src_rect.w as usize, src_rect.h as usize, tw, th);
            let dst_rect = Rect2i::new(src_rect.x, src_rect.y, tw as i32, th as i32);
            let affected = Rect2i::new(
                src_rect.x,
                src_rect.y,
                src_rect.w.max(dst_rect.w),
                src_rect.h.max(dst_rect.h),
            );
            match edit_layer_region_undoable(proj, lid, affected, "MCP Scale", |buf| {
                let (bw, bh) = (buf.width() as i32, buf.height() as i32);
                for py in src_rect.y..(src_rect.y + src_rect.h) {
                    if py < 0 || py >= bh {
                        continue;
                    }
                    for px in src_rect.x..(src_rect.x + src_rect.w) {
                        if px >= 0 && px < bw {
                            buf.set_pixel(px as usize, py as usize, Color::TRANSPARENT);
                        }
                    }
                }
                for sy in 0..th {
                    let ty = src_rect.y + sy as i32;
                    if ty < 0 || ty >= bh {
                        continue;
                    }
                    for sx in 0..tw {
                        let tx = src_rect.x + sx as i32;
                        if tx < 0 || tx >= bw {
                            continue;
                        }
                        let idx = (sy * tw + sx) * 4;
                        let c = Color::rgba(
                            scaled[idx],
                            scaled[idx + 1],
                            scaled[idx + 2],
                            scaled[idx + 3],
                        );
                        buf.set_pixel(tx as usize, ty as usize, c);
                    }
                }
            }) {
                Ok(changed) => Some((
                    ToolCallResult::json(&json!({
                        "scaled": true,
                        "width": tw,
                        "height": th,
                        "changed": changed
                    })),
                    changed,
                )),
                Err(e) => Some((ToolCallResult::error(e), false)),
            }
        }
        "region_copy" => Some(handle_region_copy(store.current_mut(), args)),
        "region_mirror" => Some(handle_region_mirror(store.current_mut(), args)),
        _ => None,
    }
}

fn has_prefixed_region_or_rect(args: &Value, region_key: &str, rect_key: &str) -> bool {
    args.get(region_key).is_some_and(|v| !v.is_null())
        || args.get(rect_key).is_some_and(|v| !v.is_null())
}

fn parse_prefixed_region_or_rect(
    args: &Value,
    region_key: &str,
    rect_key: &str,
    cw: usize,
    ch: usize,
    tile_size: crate::core::tilemap::TileSize,
) -> Result<Rect2i, String> {
    let mut sub = serde_json::Map::new();
    if let Some(v) = args.get(region_key).filter(|v| !v.is_null()) {
        sub.insert("region".to_owned(), v.clone());
    }
    if let Some(v) = args.get(rect_key).filter(|v| !v.is_null()) {
        sub.insert("rect".to_owned(), v.clone());
    }
    parse_region_or_rect(&Value::Object(sub), cw, ch, tile_size)
}

fn resolve_prefixed_layer_id(
    proj: &ProjectSession,
    args: &Value,
    id_key: &str,
    name_key: &str,
) -> Result<Option<LayerId>, String> {
    let id_val = args.get(id_key).filter(|v| !v.is_null());
    let name_val = args.get(name_key).filter(|v| !v.is_null());
    if id_val.is_none() && name_val.is_none() {
        return Ok(None);
    }
    let mut sub = serde_json::Map::new();
    if let Some(v) = id_val {
        sub.insert("layer_id".to_owned(), v.clone());
    }
    if let Some(v) = name_val {
        sub.insert("layer_name".to_owned(), v.clone());
    }
    resolve_layer_id(proj, &Value::Object(sub)).map(Some)
}

fn get_constraint_field<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get("constraints")
        .and_then(|c| c.get(key))
        .filter(|v| !v.is_null())
        .or_else(|| args.get(key).filter(|v| !v.is_null()))
}

fn is_dry_run(args: &Value) -> bool {
    args.get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn is_reject_on_clip(args: &Value) -> bool {
    get_constraint_field(args, "reject_on_clip")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn buffer_region_changed(
    orig: &crate::core::buffer::PixelBuffer,
    edited: &crate::core::buffer::PixelBuffer,
    rect: Rect2i,
) -> bool {
    for py in rect.y..rect.bottom() {
        for px in rect.x..rect.right() {
            if orig.get_pixel(px as usize, py as usize)
                != edited.get_pixel(px as usize, py as usize)
            {
                return true;
            }
        }
    }
    false
}

fn union_rects(a: Rect2i, b: Rect2i) -> Rect2i {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let min_x = a.x.min(b.x);
    let min_y = a.y.min(b.y);
    let max_x = a.x.saturating_add(a.w).max(b.x.saturating_add(b.w));
    let max_y = a.y.saturating_add(a.h).max(b.y.saturating_add(b.h));
    Rect2i::new(
        min_x,
        min_y,
        max_x.saturating_sub(min_x),
        max_y.saturating_sub(min_y),
    )
}

fn rotate_nearest_rgba(buf: &[u8], w: usize, h: usize, angle_deg: f32) -> (Vec<u8>, usize, usize) {
    let Some(in_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return (Vec::new(), 0, 0);
    };
    if w == 0 || h == 0 || !angle_deg.is_finite() || buf.len() < in_len {
        return (Vec::new(), 0, 0);
    }
    let normalized = angle_deg.rem_euclid(360.0);
    if normalized == 0.0 || normalized == 90.0 || normalized == 180.0 || normalized == 270.0 {
        return rotate_with(buf, w, h, angle_deg, TransformAlgorithm::RotSprite);
    }
    let (ow, oh) = rotated_bounds(w, h, angle_deg);
    if ow == 0 || oh == 0 {
        return (Vec::new(), 0, 0);
    }
    let Some(out_len) = ow.checked_mul(oh).and_then(|n| n.checked_mul(4)) else {
        return (Vec::new(), 0, 0);
    };
    let rad = angle_deg.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let src_cx = w as f32 * 0.5;
    let src_cy = h as f32 * 0.5;
    let dst_cx = ow as f32 * 0.5;
    let dst_cy = oh as f32 * 0.5;
    let mut out = vec![0u8; out_len];
    for oy in 0..oh {
        let dy = (oy as f32 + 0.5) - dst_cy;
        for ox in 0..ow {
            let dx = (ox as f32 + 0.5) - dst_cx;
            let sx = (dx * cos_a + dy * sin_a + src_cx).floor() as i32;
            let sy = (-dx * sin_a + dy * cos_a + src_cy).floor() as i32;
            if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                let src_idx = (sy as usize * w + sx as usize) * 4;
                let dst_idx = (oy * ow + ox) * 4;
                out[dst_idx..dst_idx + 4].copy_from_slice(&buf[src_idx..src_idx + 4]);
            }
        }
    }
    (out, ow, oh)
}

struct RegionWriteOutcome {
    pixels_written: usize,
    clipped_pixels: usize,
    changed: bool,
    dry_run: bool,
}

#[allow(clippy::too_many_arguments)]
fn write_transformed_region_undoable(
    proj: &mut ProjectSession,
    args: &Value,
    dst_lid: LayerId,
    undo_label: &'static str,
    src_bytes: &[u8],
    src_w: usize,
    src_h: usize,
    paste_x: i32,
    paste_y: i32,
    write_bounds: Rect2i,
    clear_rect: Rect2i,
    clear_dst: bool,
    blend: bool,
) -> Result<RegionWriteOutcome, String> {
    let dry_run = is_dry_run(args);
    let reject_on_clip = is_reject_on_clip(args);

    let expected_len = src_w
        .checked_mul(src_h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "source buffer dimensions overflow".to_owned())?;
    if src_bytes.len() < expected_len {
        return Err("source buffer smaller than declared dimensions".to_owned());
    }

    {
        let layer = proj
            .layers
            .layer(dst_lid)
            .ok_or_else(|| format!("layer {} not found", dst_lid.as_u64()))?;
        if layer.is_group {
            return Err("cannot draw directly onto a group layer".to_owned());
        }
        if layer.locked {
            return Err(format!("layer '{}' is locked", layer.name));
        }
    }

    let (cw, ch) = proj.layers.canvas_size();
    let canvas_rect = Rect2i::new(0, 0, cw as i32, ch as i32);
    let clamped_write = write_bounds.intersection(canvas_rect);
    let clamped_clear = clear_rect.intersection(canvas_rect);
    let affected = if clear_dst {
        union_rects(clamped_clear, clamped_write)
    } else {
        clamped_write
    };

    let constraints = if assist::has_any_constraints(args) {
        let expand = get_constraint_field(args, "max_expand_px")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .max(0) as i32;
        let mask_rect = if affected.is_empty() {
            canvas_rect
        } else {
            Rect2i::new(
                affected.x.saturating_sub(expand),
                affected.y.saturating_sub(expand),
                affected.w.saturating_add(expand.saturating_mul(2)),
                affected.h.saturating_add(expand.saturating_mul(2)),
            )
            .intersection(canvas_rect)
        };
        assist::parse_constraints(proj, args, mask_rect)?
    } else {
        EditConstraints::none()
    };

    if affected.is_empty() {
        let mut clipped = 0usize;
        for sy in 0..src_h {
            for sx in 0..src_w {
                let idx = (sy * src_w + sx) * 4;
                let a = src_bytes[idx + 3];
                if blend && a == 0 {
                    continue;
                }
                clipped += 1;
            }
        }
        if reject_on_clip && clipped > 0 {
            return Err(format!(
                "{undo_label} aborted by reject_on_clip: {clipped} pixel(s) outside allowed mask/constraints"
            ));
        }
        return Ok(RegionWriteOutcome {
            pixels_written: 0,
            clipped_pixels: clipped,
            changed: false,
            dry_run,
        });
    }

    let apply_write = |buf: &mut crate::core::buffer::PixelBuffer| -> (usize, usize) {
        let mut pixels_written = 0usize;
        let mut clipped_pixels = 0usize;
        let (bw, bh) = (buf.width() as i32, buf.height() as i32);
        if clear_dst && !constraints.alpha_lock && !clamped_clear.is_empty() {
            for py in clamped_clear.y..clamped_clear.bottom() {
                for px in clamped_clear.x..clamped_clear.right() {
                    if constraints
                        .clip_mask
                        .as_ref()
                        .is_none_or(|mask| mask.allows(px, py))
                    {
                        buf.set_pixel(px as usize, py as usize, Color::TRANSPARENT);
                    }
                }
            }
        }

        for sy in 0..src_h {
            let ty = paste_y.saturating_add(sy as i32);
            for sx in 0..src_w {
                let tx = paste_x.saturating_add(sx as i32);
                let idx = (sy * src_w + sx) * 4;
                let src_c = Color::rgba(
                    src_bytes[idx],
                    src_bytes[idx + 1],
                    src_bytes[idx + 2],
                    src_bytes[idx + 3],
                );
                if blend && src_c.a == 0 {
                    continue;
                }
                let final_c = if blend {
                    let existing = if tx >= 0 && ty >= 0 && tx < bw && ty < bh {
                        buf.get_pixel(tx as usize, ty as usize).unwrap_or_default()
                    } else {
                        Color::TRANSPARENT
                    };
                    blend_over_pixel(existing, src_c)
                } else {
                    src_c
                };
                if constraints.apply_pixel(buf, tx, ty, final_c, clamped_write) {
                    pixels_written += 1;
                } else {
                    clipped_pixels += 1;
                }
            }
        }
        (pixels_written, clipped_pixels)
    };

    if dry_run || reject_on_clip {
        let mut temp = proj.layers.layer(dst_lid).unwrap().buffer.duplicate();
        let (pixels_written, clipped_pixels) = apply_write(&mut temp);
        if reject_on_clip && clipped_pixels > 0 {
            return Err(format!(
                "{undo_label} aborted by reject_on_clip: {clipped_pixels} pixel(s) outside allowed mask/constraints"
            ));
        }
        let changed = {
            let orig = &proj.layers.layer(dst_lid).unwrap().buffer;
            buffer_region_changed(orig, &temp, affected)
        };
        if dry_run {
            return Ok(RegionWriteOutcome {
                pixels_written,
                clipped_pixels,
                changed,
                dry_run: true,
            });
        }
        let committed = edit_layer_region_undoable(proj, dst_lid, affected, undo_label, |buf| {
            for py in affected.y..affected.bottom() {
                for px in affected.x..affected.right() {
                    if let Some(c) = temp.get_pixel(px as usize, py as usize) {
                        buf.set_pixel(px as usize, py as usize, c);
                    }
                }
            }
        })?;
        return Ok(RegionWriteOutcome {
            pixels_written,
            clipped_pixels,
            changed: committed,
            dry_run: false,
        });
    }

    let mut pixels_written = 0usize;
    let mut clipped_pixels = 0usize;
    let changed = edit_layer_region_undoable(proj, dst_lid, affected, undo_label, |buf| {
        let (w, c) = apply_write(buf);
        pixels_written = w;
        clipped_pixels = c;
    })?;

    Ok(RegionWriteOutcome {
        pixels_written,
        clipped_pixels,
        changed,
        dry_run: false,
    })
}

fn handle_region_copy(proj: &mut ProjectSession, args: &Value) -> (ToolCallResult, bool) {
    let (cw, ch) = proj.layers.canvas_size();
    let src_rect = match parse_prefixed_region_or_rect(
        args,
        "src_region",
        "src_rect",
        cw,
        ch,
        proj.tile_size,
    ) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let has_explicit_dst = has_prefixed_region_or_rect(args, "dst_region", "dst_rect");
    let dst_base_rect = if has_explicit_dst {
        match parse_prefixed_region_or_rect(args, "dst_region", "dst_rect", cw, ch, proj.tile_size)
        {
            Ok(r) => r,
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else {
        src_rect
    };

    let dx = args.get("dx").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let dy = args.get("dy").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let flip = args
        .get("flip")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_ascii_lowercase();
    if !matches!(flip.as_str(), "none" | "horizontal" | "vertical" | "both") {
        return (
            ToolCallResult::error(format!(
                "invalid flip '{flip}' (expected 'none', 'horizontal', 'vertical', or 'both')"
            )),
            false,
        );
    }
    let rotate_deg = args
        .get("rotate_deg")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as f32;
    if !rotate_deg.is_finite() {
        return (ToolCallResult::error("rotate_deg must be a finite number"), false);
    }
    let algorithm = args
        .get("algorithm")
        .and_then(|v| v.as_str())
        .unwrap_or("rotsprite")
        .to_ascii_lowercase();
    if !matches!(
        algorithm.as_str(),
        "rotsprite" | "cleanedge" | "rotxel" | "pyxrot" | "nearest"
    ) {
        return (
            ToolCallResult::error(format!(
                "invalid algorithm '{algorithm}' (expected 'rotsprite', 'cleanedge', 'rotxel', 'pyxrot', or 'nearest')"
            )),
            false,
        );
    }
    let blend = args.get("blend").and_then(|v| v.as_bool()).unwrap_or(true);
    let clear_dst = args
        .get("clear_dst")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let dst_lid = match resolve_prefixed_layer_id(proj, args, "dst_layer_id", "dst_layer_name") {
        Ok(Some(id)) => id,
        Ok(None) => match resolve_layer_id(proj, args) {
            Ok(id) => id,
            Err(e) => return (ToolCallResult::error(e), false),
        },
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let src_bytes = match resolve_prefixed_layer_id(proj, args, "src_layer_id", "src_layer_name") {
        Ok(Some(src_lid)) => {
            let Some(layer) = proj.layers.layer(src_lid) else {
                return (
                    ToolCallResult::error(format!("layer {} not found", src_lid.as_u64())),
                    false,
                );
            };
            match layer.buffer.export_region(src_rect, None) {
                Some(b) => b,
                None => return (ToolCallResult::error("failed to read source rect"), false),
            }
        }
        Ok(None) => {
            let comp = proj.layers.composite_layers(&proj.tile_palette);
            match comp.export_region(src_rect, None) {
                Some(b) => b,
                None => return (ToolCallResult::error("failed to read source rect"), false),
            }
        }
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut cur_bytes = src_bytes;
    let mut cur_w = src_rect.w as usize;
    let mut cur_h = src_rect.h as usize;

    match flip.as_str() {
        "horizontal" => {
            let (b, w, h) = flip_h(&cur_bytes, cur_w, cur_h);
            cur_bytes = b;
            cur_w = w;
            cur_h = h;
        }
        "vertical" => {
            let (b, w, h) = flip_v(&cur_bytes, cur_w, cur_h);
            cur_bytes = b;
            cur_w = w;
            cur_h = h;
        }
        "both" => {
            let (b, w, h) = flip_h(&cur_bytes, cur_w, cur_h);
            let (b2, w2, h2) = flip_v(&b, w, h);
            cur_bytes = b2;
            cur_w = w2;
            cur_h = h2;
        }
        _ => {}
    }

    if rotate_deg.rem_euclid(360.0) != 0.0 {
        let (rot_bytes, rw, rh) = if algorithm == "nearest" {
            rotate_nearest_rgba(&cur_bytes, cur_w, cur_h, rotate_deg)
        } else {
            let alg = match algorithm.as_str() {
                "cleanedge" => TransformAlgorithm::CleanEdge,
                "rotxel" => TransformAlgorithm::Rotxel,
                "pyxrot" => TransformAlgorithm::PyxRot,
                _ => TransformAlgorithm::RotSprite,
            };
            rotate_with(&cur_bytes, cur_w, cur_h, rotate_deg, alg)
        };
        if rw == 0 || rh == 0 {
            return (ToolCallResult::error("rotation produced empty buffer"), false);
        }
        cur_bytes = rot_bytes;
        cur_w = rw;
        cur_h = rh;
    }

    let effective_dst_rect = Rect2i::new(
        dst_base_rect.x.saturating_add(dx),
        dst_base_rect.y.saturating_add(dy),
        dst_base_rect.w,
        dst_base_rect.h,
    );
    let paste_x = effective_dst_rect
        .x
        .saturating_add(src_rect.w.saturating_sub(cur_w as i32) / 2);
    let paste_y = effective_dst_rect
        .y
        .saturating_add(src_rect.h.saturating_sub(cur_h as i32) / 2);
    let paste_rect = Rect2i::new(paste_x, paste_y, cur_w as i32, cur_h as i32);

    let write_bounds = if has_explicit_dst {
        effective_dst_rect
    } else {
        paste_rect
    };
    let clear_rect = effective_dst_rect;

    match write_transformed_region_undoable(
        proj,
        args,
        dst_lid,
        "MCP Region Copy",
        &cur_bytes,
        cur_w,
        cur_h,
        paste_x,
        paste_y,
        write_bounds,
        clear_rect,
        clear_dst,
        blend,
    ) {
        Ok(outcome) => {
            let mut payload = json!({
                "src_rect": { "x": src_rect.x, "y": src_rect.y, "width": src_rect.w, "height": src_rect.h },
                "dst_rect": { "x": effective_dst_rect.x, "y": effective_dst_rect.y, "width": effective_dst_rect.w, "height": effective_dst_rect.h },
                "dst_layer_id": dst_lid.as_u64(),
                "pixels_written": outcome.pixels_written,
                "clipped_pixels": outcome.clipped_pixels,
                "changed": outcome.changed
            });
            if outcome.dry_run {
                payload["dry_run"] = json!(true);
            }
            let dirty = !outcome.dry_run && outcome.changed;
            (ToolCallResult::json(&payload), dirty)
        }
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_region_mirror(proj: &mut ProjectSession, args: &Value) -> (ToolCallResult, bool) {
    let (cw, ch) = proj.layers.canvas_size();
    let src_rect = match parse_prefixed_region_or_rect(
        args,
        "src_region",
        "src_rect",
        cw,
        ch,
        proj.tile_size,
    ) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let has_explicit_dst = has_prefixed_region_or_rect(args, "dst_region", "dst_rect");
    let dst_rect = if has_explicit_dst {
        match parse_prefixed_region_or_rect(args, "dst_region", "dst_rect", cw, ch, proj.tile_size)
        {
            Ok(r) => r,
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else {
        src_rect
    };

    let axis = args
        .get("axis")
        .and_then(|v| v.as_str())
        .unwrap_or("horizontal")
        .to_ascii_lowercase();
    if !matches!(axis.as_str(), "horizontal" | "vertical") {
        return (
            ToolCallResult::error(format!(
                "invalid axis '{axis}' (expected 'horizontal' or 'vertical')"
            )),
            false,
        );
    }
    let clear_dst = args
        .get("clear_dst")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let blend = args.get("blend").and_then(|v| v.as_bool()).unwrap_or(false);

    let dst_lid = match resolve_prefixed_layer_id(proj, args, "layer_id", "layer_name") {
        Ok(Some(id)) => id,
        Ok(None) => match resolve_prefixed_layer_id(proj, args, "dst_layer_id", "dst_layer_name") {
            Ok(Some(id)) => id,
            Ok(None) => proj.layers.active_layer_id(),
            Err(e) => return (ToolCallResult::error(e), false),
        },
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let src_lid = match resolve_prefixed_layer_id(proj, args, "src_layer_id", "src_layer_name") {
        Ok(Some(id)) => id,
        Ok(None) => dst_lid,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let src_bytes = {
        let Some(layer) = proj.layers.layer(src_lid) else {
            return (
                ToolCallResult::error(format!("layer {} not found", src_lid.as_u64())),
                false,
            );
        };
        match layer.buffer.export_region(src_rect, None) {
            Some(b) => b,
            None => return (ToolCallResult::error("failed to read source rect"), false),
        }
    };

    let (mirrored_bytes, mw, mh) = if axis == "vertical" {
        flip_v(&src_bytes, src_rect.w as usize, src_rect.h as usize)
    } else {
        flip_h(&src_bytes, src_rect.w as usize, src_rect.h as usize)
    };

    match write_transformed_region_undoable(
        proj,
        args,
        dst_lid,
        "MCP Region Mirror",
        &mirrored_bytes,
        mw,
        mh,
        dst_rect.x,
        dst_rect.y,
        dst_rect,
        dst_rect,
        clear_dst,
        blend,
    ) {
        Ok(outcome) => {
            let mut payload = json!({
                "src_rect": { "x": src_rect.x, "y": src_rect.y, "width": src_rect.w, "height": src_rect.h },
                "dst_rect": { "x": dst_rect.x, "y": dst_rect.y, "width": dst_rect.w, "height": dst_rect.h },
                "axis": axis,
                "pixels_written": outcome.pixels_written,
                "clipped_pixels": outcome.clipped_pixels,
                "changed": outcome.changed
            });
            if outcome.dry_run {
                payload["dry_run"] = json!(true);
            }
            let dirty = !outcome.dry_run && outcome.changed;
            (ToolCallResult::json(&payload), dirty)
        }
        Err(e) => (ToolCallResult::error(e), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tilemap::TileSize;

    fn make_store(w: usize, h: usize, tw: u32, th: u32) -> ProjectStore {
        let mut store = ProjectStore::default();
        let _ = store.new_project("SelectionTest", w, h);
        store.current_mut().tile_size = TileSize::new(tw, th);
        store
    }

    fn call_json(store: &mut ProjectStore, name: &str, args: Value) -> (Value, bool) {
        let (res, mutated) = handle(store, name, &args).expect("tool should be handled");
        assert!(!res.is_error, "tool {name} errored: {:?}", res.content);
        let text = match &res.content[0] {
            crate::mcp::protocol::ContentBlock::Text { text } => text,
            _ => panic!("expected text content"),
        };
        (serde_json::from_str(text).expect("valid JSON"), mutated)
    }

    #[test]
    fn region_copy_flip_constraints_and_single_undo() {
        let mut store = make_store(16, 8, 8, 8);
        let red = Color::rgba(0xff, 0x00, 0x00, 0xff);
        let blue = Color::rgba(0x00, 0x00, 0xff, 0xff);
        {
            let proj = store.current_mut();
            let buf = &mut proj.layers.active_layer_mut().buffer;
            // Region (0,0): pixel at (1, 1) red, (2, 1) blue
            buf.set_pixel(1, 1, red);
            buf.set_pixel(2, 1, blue);
        }

        let undo_before = store.current().undo.undo_len();
        let (res, mutated) = call_json(
            &mut store,
            "region_copy",
            json!({
                "src_region": { "col": 0, "row": 0 },
                "dst_region": { "col": 1, "row": 0 },
                "flip": "horizontal",
                "dx": 0,
                "dy": 0
            }),
        );
        assert!(mutated);
        assert_eq!(res["pixels_written"], 2);
        assert_eq!(res["clipped_pixels"], 0);
        assert_eq!(res["changed"], true);
        assert_eq!(store.current().undo.undo_len(), undo_before + 1);

        // In 8x8 region (1,0) at x=8..16, horizontal flip maps local x=1 -> local x=6 (x=14), local x=2 -> local x=5 (x=13)
        let buf = &store.current().layers.active_layer().buffer;
        assert_eq!(buf.get_pixel(14, 1), Some(red));
        assert_eq!(buf.get_pixel(13, 1), Some(blue));

        // Alpha lock constraint clips pixels written onto transparent cells
        let (res2, _) = call_json(
            &mut store,
            "region_copy",
            json!({
                "src_region": { "col": 0, "row": 0 },
                "dst_region": { "col": 1, "row": 0 },
                "alpha_lock": true
            }),
        );
        assert_eq!(res2["pixels_written"], 0);
        assert_eq!(res2["clipped_pixels"], 2);
        assert_eq!(res2["changed"], false);
    }

    #[test]
    fn region_mirror_horizontal_and_locked_layer_rejection() {
        let mut store = make_store(16, 8, 8, 8);
        let green = Color::rgba(0x00, 0xff, 0x00, 0xff);
        {
            let proj = store.current_mut();
            let buf = &mut proj.layers.active_layer_mut().buffer;
            buf.set_pixel(0, 2, green);
            buf.set_pixel(1, 2, green);
            // Put stale pixel in dst region (1,0) to verify clear_dst=true default clears it
            buf.set_pixel(8, 5, Color::rgba(0xff, 0xff, 0x00, 0xff));
        }

        let undo_before = store.current().undo.undo_len();
        let (res, mutated) = call_json(
            &mut store,
            "region_mirror",
            json!({
                "src_region": { "col": 0, "row": 0 },
                "dst_region": { "col": 1, "row": 0 },
                "axis": "horizontal"
            }),
        );
        assert!(mutated);
        assert_eq!(res["axis"], "horizontal");
        assert_eq!(res["changed"], true);
        assert_eq!(store.current().undo.undo_len(), undo_before + 1);

        let buf = &store.current().layers.active_layer().buffer;
        assert_eq!(buf.get_pixel(15, 2), Some(green));
        assert_eq!(buf.get_pixel(14, 2), Some(green));
        assert_eq!(buf.get_pixel(8, 5), Some(Color::TRANSPARENT));

        // Locked layer must be rejected
        store.current_mut().layers.active_layer_mut().locked = true;
        let (err_res, err_mut) = handle(
            &mut store,
            "region_mirror",
            &json!({
                "src_region": { "col": 0, "row": 0 },
                "dst_region": { "col": 1, "row": 0 }
            }),
        )
        .unwrap();
        assert!(err_res.is_error);
        assert!(!err_mut);
    }

    #[test]
    fn region_copy_and_mirror_dry_run_reject_on_clip_max_expand_and_shifted_clear() {
        let mut store = make_store(16, 8, 8, 8);
        let red = Color::rgba(0xff, 0x00, 0x00, 0xff);
        let yellow = Color::rgba(0xff, 0xff, 0x00, 0xff);
        {
            let proj = store.current_mut();
            let base_id = proj.layers.active_layer_id();
            proj.layers.set_name(base_id, "clip_ref");
            // Opaque pixel at x=7, y=1 is 1px OUTSIDE dst_rect x=8..16, y=0..8!
            proj.layers.active_layer_mut().buffer.set_pixel(7, 1, red);

            let work_id = proj.layers.add_layer("work");
            proj.layers.set_active(work_id);
            let buf = &mut proj.layers.layer_mut(work_id).unwrap().buffer;
            // Source pixel at (0, 1)
            buf.set_pixel(0, 1, red);
            // Stale pixel at shifted dst (9, 2) and unshifted dst (8, 2)
            buf.set_pixel(8, 2, yellow);
            buf.set_pixel(9, 2, yellow);
        }

        // 1. max_expand_px=1 should dilate from clip_ref pixel (7, 1) into (8, 1) inside dst_rect
        let (res_expand, mut_expand) = call_json(
            &mut store,
            "region_copy",
            json!({
                "src_rect": { "x": 0, "y": 1, "width": 1, "height": 1 },
                "dst_rect": { "x": 8, "y": 1, "width": 1, "height": 1 },
                "src_layer_name": "work",
                "dst_layer_name": "work",
                "clip_layer_name": "clip_ref",
                "max_expand_px": 1,
                "reject_on_clip": true
            }),
        );
        assert!(mut_expand);
        assert_eq!(res_expand["pixels_written"], 1);
        assert_eq!(res_expand["clipped_pixels"], 0);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(8, 1),
            Some(red)
        );

        // 2. dry_run=true does not mutate canvas or undo stack
        let undo_before = store.current().undo.undo_len();
        let (res_dry, mut_dry) = call_json(
            &mut store,
            "region_copy",
            json!({
                "src_rect": { "x": 0, "y": 1, "width": 1, "height": 1 },
                "dst_rect": { "x": 10, "y": 1, "width": 1, "height": 1 },
                "src_layer_name": "work",
                "dst_layer_name": "work",
                "dry_run": true
            }),
        );
        assert!(!mut_dry);
        assert_eq!(res_dry["dry_run"], true);
        assert_eq!(res_dry["changed"], true);
        assert_eq!(store.current().undo.undo_len(), undo_before);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(10, 1),
            Some(Color::TRANSPARENT)
        );

        // 3. reject_on_clip=true aborts region_mirror without mutating canvas or undo stack
        let (rej_res, rej_mut) = handle(
            &mut store,
            "region_mirror",
            &json!({
                "src_rect": { "x": 0, "y": 1, "width": 2, "height": 1 },
                "dst_rect": { "x": 10, "y": 1, "width": 2, "height": 1 },
                "layer_name": "work",
                "alpha_lock": true,
                "reject_on_clip": true
            }),
        )
        .unwrap();
        assert!(rej_res.is_error);
        assert!(!rej_mut);
        assert_eq!(store.current().undo.undo_len(), undo_before);

        // 4. dry_run=true on region_mirror returns dry_run: true without mutation
        let (mir_dry, mir_mut) = call_json(
            &mut store,
            "region_mirror",
            json!({
                "src_rect": { "x": 0, "y": 1, "width": 2, "height": 1 },
                "dst_rect": { "x": 10, "y": 1, "width": 2, "height": 1 },
                "layer_name": "work",
                "dry_run": true
            }),
        );
        assert!(!mir_mut);
        assert_eq!(mir_dry["dry_run"], true);
        assert_eq!(mir_dry["changed"], true);
        assert_eq!(store.current().undo.undo_len(), undo_before);

        // 5. clear_dst=true with dx=1 clears shifted effective_dst_rect (x=9..10), preserving unshifted (8, 2)
        let (_, mut_shift) = call_json(
            &mut store,
            "region_copy",
            json!({
                "src_rect": { "x": 0, "y": 1, "width": 1, "height": 1 },
                "dst_rect": { "x": 8, "y": 2, "width": 1, "height": 1 },
                "dx": 1,
                "dy": 0,
                "src_layer_name": "work",
                "dst_layer_name": "work",
                "clear_dst": true,
                "blend": false
            }),
        );
        assert!(mut_shift);
        let buf = &store.current().layers.active_layer().buffer;
        assert_eq!(buf.get_pixel(8, 2), Some(yellow));
        assert_eq!(buf.get_pixel(9, 2), Some(red));
    }
}
