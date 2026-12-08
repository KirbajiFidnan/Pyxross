//! Selection, clipboard, and pixel-art transform MCP tools (`selection_*`, `transform_*`).

use serde_json::{json, Value};

use crate::core::brush::blend_over_pixel;
use crate::core::clipboard::ClipboardRegion;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::select::{
    delete_selected_command, flip_selected_command, move_selection_to_command, Selection,
};
use crate::core::selection_ops::{lasso_shape, magic_wand_shape};
use crate::core::transform::{rotate_with, scale_nn, TransformAlgorithm};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{edit_layer_region_undoable, resolve_layer_id};
use crate::ui::project::ProjectStore;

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
        _ => None,
    }
}
