//! Region & animation sequence MCP tools (`anim_*`).

use serde_json::{json, Value};

use crate::core::math::Rect2i;
use crate::core::model::frame::Frame;
use crate::core::model::region::Region;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::sync_animation_controller;
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "anim_list",
            description: "List all animation sequences and their frames (region rects, delays, tags, playback state).",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "anim_create",
            description: "Create a new animation sequence and make it active.",
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "looping": { "type": "boolean", "description": "Default: true." }
                }
            }),
        },
        ToolDef {
            name: "anim_delete",
            description: "Delete an animation sequence by index.",
            input_schema: json!({
                "type": "object",
                "required": ["index"],
                "properties": { "index": { "type": "integer", "minimum": 0 } }
            }),
        },
        ToolDef {
            name: "anim_set_active",
            description: "Select the active animation sequence by index.",
            input_schema: json!({
                "type": "object",
                "required": ["index"],
                "properties": { "index": { "type": "integer", "minimum": 0 } }
            }),
        },
        ToolDef {
            name: "anim_add_frames",
            description: "Append one or more region-based frames to the active animation. Prefer addressing by region grid `{col, row}` or row-major `{region_index}` (automatically sized to project tile_size). Legacy explicit `{x, y, width, height}` is also supported.",
            input_schema: json!({
                "type": "object",
                "required": ["frames"],
                "properties": {
                    "replace": { "type": "boolean", "description": "Clear existing frames before adding (default: false)." },
                    "frames": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "col": { "type": "integer", "minimum": 0, "description": "Region column (0-based). Pair with row." },
                                "row": { "type": "integer", "minimum": 0, "description": "Region row (0-based). Pair with col." },
                                "region_index": { "type": "integer", "minimum": 0, "description": "Row-major region index (0..cols*rows-1)." },
                                "x": { "type": "integer", "description": "Legacy explicit pixel X." },
                                "y": { "type": "integer", "description": "Legacy explicit pixel Y." },
                                "width": { "type": "integer", "minimum": 1, "description": "Legacy explicit pixel width." },
                                "height": { "type": "integer", "minimum": 1, "description": "Legacy explicit pixel height." },
                                "delay_ms": { "type": "integer", "minimum": 10 },
                                "name": { "type": "string" }
                            }
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "anim_set_props",
            description: "Update the active animation's name, looping flag, delay_multiplier, or tags.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "looping": { "type": "boolean" },
                    "delay_multiplier": { "type": "number", "minimum": 0.1, "maximum": 10.0 },
                    "tags": { "type": "array", "items": { "type": "string" } }
                }
            }),
        },
        ToolDef {
            name: "anim_playback",
            description: "Control live animation preview playback (play, stop, restart, or goto a specific frame_index).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["play", "stop", "restart"] },
                    "frame_index": { "type": "integer", "minimum": 0 }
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
        "anim_list" => {
            let proj = store.current();
            let anims: Vec<Value> = proj
                .animations
                .iter()
                .enumerate()
                .map(|(i, seq)| {
                    let frames: Vec<Value> = seq
                        .iter()
                        .enumerate()
                        .map(|(fi, f)| {
                            json!({
                                "index": fi,
                                "name": f.region.name,
                                "rect": {
                                    "x": f.region.rect.x,
                                    "y": f.region.rect.y,
                                    "width": f.region.rect.w,
                                    "height": f.region.rect.h
                                },
                                "delay_ms": f.delay_ms,
                                "effective_delay_ms": seq.effective_delay_ms(fi)
                            })
                        })
                        .collect();
                    json!({
                        "index": i,
                        "name": seq.name(),
                        "active": i == proj.animations.active(),
                        "looping": seq.looping(),
                        "delay_multiplier": seq.delay_multiplier(),
                        "tags": seq.tags(),
                        "frames": frames
                    })
                })
                .collect();
            Some((
                ToolCallResult::json(&json!({
                    "active_index": proj.animations.active(),
                    "playing": proj.animation.is_playing(),
                    "current_frame": proj.animation.current_index(),
                    "animations": anims
                })),
                false,
            ))
        }
        "anim_create" => {
            let Some(aname) = args.get("name").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("name is required"), false));
            };
            let looping = args
                .get("looping")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let proj = store.current_mut();
            let idx = proj.animations.add(aname);
            proj.animations.set_active(idx);
            proj.animations.active_mut().set_looping(looping);
            sync_controller(proj);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({ "index": idx, "name": aname, "looping": looping })),
                true,
            ))
        }
        "anim_delete" => {
            let Some(idx) = args.get("index").and_then(|v| v.as_u64()).map(|v| v as usize) else {
                return Some((ToolCallResult::error("index is required"), false));
            };
            let proj = store.current_mut();
            let ok = proj.animations.remove(idx);
            if ok {
                sync_controller(proj);
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({
                    "deleted": ok,
                    "active_index": proj.animations.active()
                })),
                ok,
            ))
        }
        "anim_set_active" => {
            let Some(idx) = args.get("index").and_then(|v| v.as_u64()).map(|v| v as usize) else {
                return Some((ToolCallResult::error("index is required"), false));
            };
            let proj = store.current_mut();
            let ok = proj.animations.set_active(idx);
            if ok {
                sync_controller(proj);
            }
            Some((
                ToolCallResult::json(&json!({
                    "changed": ok,
                    "active_index": proj.animations.active()
                })),
                ok,
            ))
        }
        "anim_add_frames" => {
            let Some(frames_val) = args.get("frames").and_then(|v| v.as_array()) else {
                return Some((ToolCallResult::error("frames array is required"), false));
            };
            let replace = args
                .get("replace")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let proj = store.current_mut();
            if replace {
                let seq = proj.animations.active_mut();
                while !seq.is_empty() {
                    seq.remove(0);
                }
            }
            let (cw, ch) = proj.layers.canvas_size();
            let tw = proj.tile_size.w.max(1) as i32;
            let th = proj.tile_size.h.max(1) as i32;
            let grid_cols = ((cw as i32) / tw).max(1);
            let mut added = 0usize;
            let mut warnings = Vec::new();
            for (i, f) in frames_val.iter().enumerate() {
                let (x, y, w, h) = if let (Some(col), Some(row)) = (
                    f.get("col").and_then(|v| v.as_u64()).map(|v| v as i32),
                    f.get("row").and_then(|v| v.as_u64()).map(|v| v as i32),
                ) {
                    (col.saturating_mul(tw), row.saturating_mul(th), tw, th)
                } else if let Some(ridx) = f.get("region_index").and_then(|v| v.as_u64()).map(|v| v as i32) {
                    let col = ridx % grid_cols;
                    let row = ridx / grid_cols;
                    (col.saturating_mul(tw), row.saturating_mul(th), tw, th)
                } else if let (Some(x), Some(y), Some(w), Some(h)) = (
                    f.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
                    f.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
                    f.get("width").and_then(|v| v.as_i64()).map(|v| v as i32),
                    f.get("height").and_then(|v| v.as_i64()).map(|v| v as i32),
                ) {
                    (x, y, w, h)
                } else {
                    return Some((
                        ToolCallResult::error(format!(
                            "frames[{i}] requires {{col, row}}, {{region_index}}, or {{x, y, width, height}}"
                        )),
                        false,
                    ));
                };
                if w <= 0 || h <= 0 {
                    return Some((
                        ToolCallResult::error(format!("frames[{i}] width/height must be positive")),
                        false,
                    ));
                }
                if x < 0 || y < 0 || x + w > cw as i32 || y + h > ch as i32 {
                    warnings.push(format!(
                        "frames[{i}] rect ({x},{y},{w}x{h}) exceeds canvas bounds ({cw}x{ch})"
                    ));
                }
                if w != tw || h != th || x % tw != 0 || y % th != 0 {
                    warnings.push(format!(
                        "frames[{i}] rect ({x},{y},{w}x{h}) is not aligned to project tile_size ({tw}x{th})"
                    ));
                }
                let delay = f.get("delay_ms").and_then(|v| v.as_u64()).unwrap_or(100) as u32;
                let fname = f
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Frame {}", proj.animations.active_ref().len()));
                let region = Region::new(Rect2i::new(x, y, w, h), fname);
                if proj.animations.active_mut().push(Frame::new(region, delay)) {
                    added += 1;
                }
            }
            sync_animation_controller(proj);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "added": added,
                    "total_frames": proj.animations.active_ref().len(),
                    "warnings": warnings
                })),
                true,
            ))
        }
        "anim_set_props" => {
            let proj = store.current_mut();
            let seq = proj.animations.active_mut();
            if let Some(n) = args.get("name").and_then(|v| v.as_str()) {
                seq.set_name(n);
            }
            if let Some(lp) = args.get("looping").and_then(|v| v.as_bool()) {
                seq.set_looping(lp);
            }
            if let Some(mult) = args.get("delay_multiplier").and_then(|v| v.as_f64()) {
                seq.set_delay_multiplier(mult);
            }
            if let Some(tags_val) = args.get("tags").and_then(|v| v.as_array()) {
                let tags: Vec<String> = tags_val
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                seq.set_tags(tags);
            }
            sync_controller(proj);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "name": proj.animations.active_ref().name(),
                    "looping": proj.animations.active_ref().looping(),
                    "delay_multiplier": proj.animations.active_ref().delay_multiplier(),
                    "tags": proj.animations.active_ref().tags()
                })),
                true,
            ))
        }
        "anim_playback" => {
            let proj = store.current_mut();
            if let Some(action) = args.get("action").and_then(|v| v.as_str()) {
                match action.to_ascii_lowercase().as_str() {
                    "play" => proj.animation.play(),
                    "stop" | "pause" => proj.animation.stop(),
                    "restart" => proj.animation.restart(),
                    other => {
                        return Some((
                            ToolCallResult::error(format!("unknown playback action: '{other}'")),
                            false,
                        ))
                    }
                }
            }
            if let Some(fi) = args.get("frame_index").and_then(|v| v.as_u64()) {
                proj.animation.goto(fi as usize);
            }
            Some((
                ToolCallResult::json(&json!({
                    "playing": proj.animation.is_playing(),
                    "current_frame": proj.animation.current_index(),
                    "frame_count": proj.animation.frame_count()
                })),
                true,
            ))
        }
        _ => None,
    }
}

fn sync_controller(proj: &mut crate::ui::project::ProjectSession) {
    sync_animation_controller(proj);
}
