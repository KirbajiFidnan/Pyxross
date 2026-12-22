//! Modular MCP tool registry and shared parsing/undo helpers.

pub mod animation;
pub mod assist;
pub mod draw;
pub mod editor;
pub mod io_tools;
pub mod layers;
pub mod palette;
pub mod project;
pub mod selection;
pub mod tilemap;
pub mod vision;
pub mod workflow;

use serde_json::{json, Value};

use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::model::{BlendMode, LayerId};
use crate::core::tilemap::TileSize;
use crate::core::undo::{DeltaRecorder, ReverseDeltaCommand};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::ui::project::{ProjectSession, ProjectStore};

/// Return all registered MCP tool definitions for `tools/list`.
pub fn all_tool_defs() -> Vec<ToolDef> {
    let mut defs = Vec::with_capacity(64);
    defs.extend(project::defs());
    defs.extend(vision::defs());
    defs.extend(draw::defs());
    defs.extend(layers::defs());
    defs.extend(selection::defs());
    defs.extend(tilemap::defs());
    defs.extend(animation::defs());
    defs.extend(palette::defs());
    defs.extend(io_tools::defs());
    defs.extend(editor::defs());
    defs.extend(assist::defs());
    defs.extend(workflow::defs());
    defs
}

/// Dispatch a `tools/call` invocation to the matching domain handler.
/// Returns `(result, mutated)` where `mutated` signals the GUI to refresh textures/redraw.
pub fn dispatch_tool(
    store: &mut ProjectStore,
    name: &str,
    args: &Value,
) -> (ToolCallResult, bool) {
    if let Some(res) = project::handle(store, name, args) {
        return res;
    }
    if let Some(res) = vision::handle(store, name, args) {
        return res;
    }
    if let Some(res) = draw::handle(store, name, args) {
        return res;
    }
    if let Some(res) = layers::handle(store, name, args) {
        return res;
    }
    if let Some(res) = selection::handle(store, name, args) {
        return res;
    }
    if let Some(res) = tilemap::handle(store, name, args) {
        return res;
    }
    if let Some(res) = animation::handle(store, name, args) {
        return res;
    }
    if let Some(res) = palette::handle(store, name, args) {
        return res;
    }
    if let Some(res) = io_tools::handle(store, name, args) {
        return res;
    }
    if let Some(res) = editor::handle(store, name, args) {
        return res;
    }
    if let Some(res) = assist::handle(store, name, args) {
        return res;
    }
    if let Some(res) = workflow::handle(store, name, args) {
        return res;
    }
    (ToolCallResult::error(format!("Unknown tool: {name}")), false)
}

// ---------------------------------------------------------------------------
// Shared argument parsing helpers
// ---------------------------------------------------------------------------

/// Parse a color from either a hex string (`"#RRGGBB"`, `"#RRGGBBAA"`, `"#RGB"`, `"#RGBA"`)
/// or an `[r, g, b]` / `[r, g, b, a]` JSON array.
pub fn parse_color(val: &Value) -> Result<Color, String> {
    if let Some(s) = val.as_str() {
        let hex = s.trim().trim_start_matches('#');
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).map_err(|_| bad_color(s))? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).map_err(|_| bad_color(s))? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).map_err(|_| bad_color(s))? * 17;
                Ok(Color::rgba(r, g, b, 255))
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).map_err(|_| bad_color(s))? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).map_err(|_| bad_color(s))? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).map_err(|_| bad_color(s))? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).map_err(|_| bad_color(s))? * 17;
                Ok(Color::rgba(r, g, b, a))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| bad_color(s))?;
                let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| bad_color(s))?;
                let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| bad_color(s))?;
                Ok(Color::rgba(r, g, b, 255))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| bad_color(s))?;
                let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| bad_color(s))?;
                let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| bad_color(s))?;
                let a = u8::from_str_radix(&hex[6..8], 16).map_err(|_| bad_color(s))?;
                Ok(Color::rgba(r, g, b, a))
            }
            _ => Err(bad_color(s)),
        }
    } else if let Some(arr) = val.as_array() {
        if arr.len() == 3 || arr.len() == 4 {
            let r = arr[0].as_u64().ok_or_else(|| "color r must be 0..255".to_owned())? as u8;
            let g = arr[1].as_u64().ok_or_else(|| "color g must be 0..255".to_owned())? as u8;
            let b = arr[2].as_u64().ok_or_else(|| "color b must be 0..255".to_owned())? as u8;
            let a = if arr.len() == 4 {
                arr[3].as_u64().ok_or_else(|| "color a must be 0..255".to_owned())? as u8
            } else {
                255
            };
            Ok(Color::rgba(r, g, b, a))
        } else {
            Err("color array must have 3 or 4 elements".to_owned())
        }
    } else {
        Err("color must be hex string (#RRGGBB / #RRGGBBAA) or [r,g,b,a] array".to_owned())
    }
}

fn bad_color(s: &str) -> String {
    format!("invalid hex color: '{s}' (expected #RRGGBB or #RRGGBBAA)")
}

pub fn color_to_hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
}

/// Resolve a target layer id from optional `layer_id` (u64) or `layer_name` (string),
/// defaulting to the project's currently active layer.
pub fn resolve_layer_id(project: &ProjectSession, args: &Value) -> Result<LayerId, String> {
    if let Some(raw_id) = args.get("layer_id").and_then(|v| v.as_u64()) {
        let id = LayerId::new(raw_id);
        if project.layers.layer(id).is_some() {
            return Ok(id);
        }
        return Err(format!("layer_id {raw_id} not found"));
    }
    if let Some(name) = args.get("layer_name").and_then(|v| v.as_str()) {
        if let Some(layer) = project.layers.iter().find(|l| l.name == name) {
            return Ok(layer.id);
        }
        return Err(format!("layer_name '{name}' not found"));
    }
    Ok(project.layers.active_layer_id())
}

/// Parse an optional `rect` object `{x, y, width, height}` clamped to the canvas.
pub fn parse_optional_rect(
    args: &Value,
    key: &str,
    canvas_w: usize,
    canvas_h: usize,
) -> Result<Rect2i, String> {
    let full = Rect2i::new(0, 0, canvas_w as i32, canvas_h as i32);
    let Some(obj) = args.get(key) else {
        return Ok(full);
    };
    if obj.is_null() {
        return Ok(full);
    }
    let x = obj.get("x").and_then(|v| v.as_i64()).ok_or("rect.x required")? as i32;
    let y = obj.get("y").and_then(|v| v.as_i64()).ok_or("rect.y required")? as i32;
    let w = obj.get("width").and_then(|v| v.as_i64()).ok_or("rect.width required")? as i32;
    let h = obj.get("height").and_then(|v| v.as_i64()).ok_or("rect.height required")? as i32;
    if w <= 0 || h <= 0 {
        return Err("rect width and height must be positive".to_owned());
    }
    let req = Rect2i::new(x, y, w, h);
    let inter = req.intersection(full);
    if inter.is_empty() {
        Err("rect does not intersect canvas".to_owned())
    } else {
        Ok(inter)
    }
}

/// Compute the region grid summary for a canvas and tile size.
pub fn region_grid_json(canvas_w: usize, canvas_h: usize, tile: TileSize) -> Value {
    let tw = tile.w.max(1) as usize;
    let th = tile.h.max(1) as usize;
    let cols = canvas_w / tw;
    let rows = canvas_h / th;
    let remainder_x = canvas_w % tw;
    let remainder_y = canvas_h % th;
    json!({
        "cols": cols,
        "rows": rows,
        "total_regions": cols * rows,
        "remainder_x": remainder_x,
        "remainder_y": remainder_y,
        "exact_fit": remainder_x == 0 && remainder_y == 0
    })
}

/// Parse an optional `region` ({col, row}) or `rect` ({x, y, width, height}) clamped to the canvas.
/// `region` takes precedence over `rect` when provided.
pub fn parse_region_or_rect(
    args: &Value,
    canvas_w: usize,
    canvas_h: usize,
    tile: TileSize,
) -> Result<Rect2i, String> {
    if let Some(reg) = args.get("region") {
        if !reg.is_null() {
            let col = reg
                .get("col")
                .and_then(|v| v.as_u64())
                .ok_or("region.col required (non-negative integer)")? as i32;
            let row = reg
                .get("row")
                .and_then(|v| v.as_u64())
                .ok_or("region.row required (non-negative integer)")? as i32;
            let tw = tile.w.max(1) as i32;
            let th = tile.h.max(1) as i32;
            let full = Rect2i::new(0, 0, canvas_w as i32, canvas_h as i32);
            let req = Rect2i::new(col.saturating_mul(tw), row.saturating_mul(th), tw, th);
            let inter = req.intersection(full);
            return if inter.is_empty() {
                Err(format!(
                    "region ({col}, {row}) is outside canvas ({canvas_w}x{canvas_h}, tile_size={tw}x{th})"
                ))
            } else {
                Ok(inter)
            };
        }
    }
    parse_optional_rect(args, "rect", canvas_w, canvas_h)
}

/// Synchronize a project's live `AnimationController` with its active `AnimationSequence`.
pub fn sync_animation_controller(proj: &mut ProjectSession) {
    let delays = proj.effective_frame_delays();
    let count = proj.sequence().len();
    let looping = proj.sequence().looping();
    proj.animation.set_delays(delays);
    proj.animation.set_frame_count(count);
    proj.animation.set_looping(looping);
}

pub fn parse_blend_mode(s: &str) -> Result<BlendMode, String> {
    match s.to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "normal" => Ok(BlendMode::Normal),
        "darken" => Ok(BlendMode::Darken),
        "multiply" => Ok(BlendMode::Multiply),
        "colorburn" => Ok(BlendMode::ColorBurn),
        "linearburn" => Ok(BlendMode::LinearBurn),
        "darkercolor" => Ok(BlendMode::DarkerColor),
        "lighten" => Ok(BlendMode::Lighten),
        "screen" => Ok(BlendMode::Screen),
        "colordodge" => Ok(BlendMode::ColorDodge),
        "add" | "lineardodge" => Ok(BlendMode::Add),
        "lightercolor" => Ok(BlendMode::LighterColor),
        "overlay" => Ok(BlendMode::Overlay),
        "softlight" => Ok(BlendMode::SoftLight),
        "hardlight" => Ok(BlendMode::HardLight),
        "vividlight" => Ok(BlendMode::VividLight),
        "linearlight" => Ok(BlendMode::LinearLight),
        "pinlight" => Ok(BlendMode::PinLight),
        "hardmix" => Ok(BlendMode::HardMix),
        "difference" => Ok(BlendMode::Difference),
        "exclusion" => Ok(BlendMode::Exclusion),
        "subtract" => Ok(BlendMode::Subtract),
        "divide" => Ok(BlendMode::Divide),
        "invert" => Ok(BlendMode::Invert),
        "hue" => Ok(BlendMode::Hue),
        "saturation" => Ok(BlendMode::Saturation),
        "color" => Ok(BlendMode::Color),
        "luminosity" => Ok(BlendMode::Luminosity),
        other => Err(format!("unknown blend mode: '{other}'")),
    }
}

pub fn blend_mode_name(b: BlendMode) -> &'static str {
    b.label()
}

/// Record an undoable pixel edit on `layer_id` over `region` (clamped to canvas).
/// Checks that the layer exists, is not a group, and is not locked.
/// Pushes a [`ReverseDeltaCommand`] onto `project.undo` if any pixels actually changed.
pub fn edit_layer_region_undoable<F>(
    project: &mut ProjectSession,
    layer_id: LayerId,
    region: Rect2i,
    undo_label: &'static str,
    mutate: F,
) -> Result<bool, String>
where
    F: FnOnce(&mut crate::core::buffer::PixelBuffer),
{
    let (cw, ch) = project.layers.canvas_size();
    let canvas_rect = Rect2i::new(0, 0, cw as i32, ch as i32);
    let clamped = region.intersection(canvas_rect);
    if clamped.is_empty() {
        return Ok(false);
    }
    {
        let layer = project
            .layers
            .layer(layer_id)
            .ok_or_else(|| format!("layer {} not found", layer_id.as_u64()))?;
        if layer.is_group {
            return Err("cannot draw directly onto a group layer".to_owned());
        }
        if layer.locked {
            return Err(format!("layer '{}' is locked", layer.name));
        }
    }

    let Some(recorder) = ({
        let layer = project.layers.layer(layer_id).unwrap();
        DeltaRecorder::begin(undo_label, layer_id, &layer.buffer, clamped)
    }) else {
        return Ok(false);
    };

    {
        let layer = project.layers.layer_mut(layer_id).unwrap();
        mutate(&mut layer.buffer);
    }

    let changed = {
        let layer = project.layers.layer(layer_id).unwrap();
        !recorder.is_empty_delta(&layer.buffer)
    };

    if changed {
        let cmd: ReverseDeltaCommand = {
            let layer = project.layers.layer(layer_id).unwrap();
            recorder.finish(&layer.buffer)
        };
        project.undo.push(Box::new(cmd));
        project.mark_dirty();
    }
    Ok(changed)
}

/// Compact JSON summary of a `ProjectSession` for `project_get_info` and resources.
pub fn project_summary_json(project: &ProjectSession) -> Value {
    let (w, h) = project.layers.canvas_size();
    let active_layer = project.layers.active_layer_id().as_u64();
    let layers: Vec<Value> = project
        .layers
        .iter()
        .enumerate()
        .map(|(idx, l)| {
            json!({
                "index": idx,
                "id": l.id.as_u64(),
                "name": l.name,
                "visible": l.visible,
                "opacity": l.opacity,
                "blend_mode": blend_mode_name(l.blend),
                "locked": l.locked,
                "is_group": l.is_group,
                "parent": l.parent.map(|p| p.as_u64()),
                "has_tilemap": l.tilemap.is_some(),
                "active": l.id.as_u64() == active_layer
            })
        })
        .collect();

    let animations: Vec<Value> = project
        .animations
        .iter()
        .enumerate()
        .map(|(idx, seq)| {
            json!({
                "index": idx,
                "name": seq.name(),
                "frame_count": seq.len(),
                "looping": seq.looping(),
                "delay_multiplier": seq.delay_multiplier(),
                "tags": seq.tags(),
                "active": idx == project.animations.active()
            })
        })
        .collect();

    let palette_colors: Vec<String> = project
        .palettes
        .get(project.active_palette)
        .map(|p| {
            p.entries()
                .iter()
                .map(|&c| color_to_hex(Color::from(c)))
                .collect()
        })
        .unwrap_or_default();

    json!({
        "id": project.id.raw(),
        "name": project.name,
        "path": project.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "modified": project.modified,
        "canvas": { "width": w, "height": h },
        "tile_size": { "width": project.tile_size.w, "height": project.tile_size.h },
        "region_grid": region_grid_json(w, h, project.tile_size),
        "active_layer_id": active_layer,
        "layers": layers,
        "animations": animations,
        "tile_palette_count": project.tile_palette.tiles.len(),
        "primary_color": color_to_hex(project.color),
        "secondary_color": color_to_hex(project.secondary_color),
        "palette_colors": palette_colors,
        "active_tool": format!("{:?}", project.tool_state.tool()),
        "grid_visible": project.grid_visible,
        "selection": project.selection.as_ref().map(|s| {
            let b = s.rect();
            json!({ "x": b.x, "y": b.y, "width": b.w, "height": b.h })
        }),
        "undo": {
            "can_undo": project.undo.can_undo(),
            "can_redo": project.undo.can_redo(),
            "undo_count": project.undo.undo_len(),
            "redo_count": project.undo.redo_len(),
            "top_undo": project.undo.top_undo_name()
        },
        "camera": {
            "zoom_percent": project.camera.zoom_percent(),
            "pan": [project.camera.pan().0, project.camera.pan().1]
        }
    })
}
