//! Visual inspection tools: PNG canvas snapshots (for multimodal AI vision)
//! and exact pixel reading.

use serde_json::{json, Value};

use crate::core::buffer::PixelBuffer;
use crate::core::math::Rect2i;
use crate::core::png_codec::encode_png;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{color_to_hex, parse_optional_rect, resolve_layer_id};
use crate::ui::project::{ProjectSession, ProjectStore};

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "canvas_snapshot",
            description: "Render the current composite canvas (or a single layer or sub-rectangle) to a PNG image returned directly as an MCP image block so you can visually inspect your pixel art. Supports nearest-neighbor integer upscaling and optional checkerboard background + tile grid overlay.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer", "description": "Optional: snapshot only this layer instead of full composite." },
                    "layer_name": { "type": "string", "description": "Optional: snapshot only this named layer." },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        },
                        "description": "Optional sub-rectangle to crop."
                    },
                    "scale": { "type": "integer", "minimum": 1, "maximum": 16, "description": "Nearest-neighbor integer upscale factor (default: 1, recommended 4-8 for small sprites)." },
                    "checkerboard": { "type": "boolean", "description": "Draw transparency checkerboard behind pixels (default: false)." },
                    "grid": { "type": "boolean", "description": "Overlay subtle tile grid lines when scale >= 2 (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "canvas_read_pixels",
            description: "Read exact RGBA pixel values (hex strings #rrggbbaa) from the composite canvas or a specific layer within a rectangle.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "non_transparent_only": { "type": "boolean", "description": "If true, return compact list of [x, y, hex] for pixels with alpha > 0 instead of a full 2D grid." }
                }
            }),
        },
        ToolDef {
            name: "anim_render_frame",
            description: "Render a specific frame index of the active (or named) animation sequence as a PNG image block.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "animation_index": { "type": "integer", "description": "Optional animation sequence index (defaults to active animation)." },
                    "frame_index": { "type": "integer", "minimum": 0, "description": "Frame index to render (default: 0)." },
                    "scale": { "type": "integer", "minimum": 1, "maximum": 16, "description": "Integer nearest-neighbor upscale factor (default: 4)." }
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
        "canvas_snapshot" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_optional_rect(args, "rect", cw, ch) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let scale = args
                .get("scale")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 16) as usize;
            let checker = args
                .get("checkerboard")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let grid = args.get("grid").and_then(|v| v.as_bool()).unwrap_or(false);

            let src_buf = match get_source_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };

            let (out_w, out_h, rgba) =
                render_region_rgba(&src_buf, rect, scale, checker, grid, proj.tile_size);
            match encode_png(out_w, out_h, &rgba) {
                Ok(png_bytes) => {
                    let meta = json!({
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "scale": scale,
                        "image_width": out_w,
                        "image_height": out_h
                    });
                    Some((ToolCallResult::image_png(&png_bytes, Some(meta)), false))
                }
                Err(e) => Some((
                    ToolCallResult::error(format!("PNG encode failed: {e}")),
                    false,
                )),
            }
        }
        "canvas_read_pixels" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_optional_rect(args, "rect", cw, ch) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let non_transparent = args
                .get("non_transparent_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if !non_transparent && (rect.w as usize * rect.h as usize) > 16384 {
                return Some((
                    ToolCallResult::error(
                        "rect exceeds 16384 pixels for full 2D grid; pass a smaller rect or non_transparent_only=true",
                    ),
                    false,
                ));
            }

            let src_buf = match get_source_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };

            if non_transparent {
                let mut pixels = Vec::new();
                for y in rect.y..(rect.y + rect.h) {
                    for x in rect.x..(rect.x + rect.w) {
                        if let Some(c) = src_buf.get_pixel(x as usize, y as usize) {
                            if c.a > 0 {
                                pixels.push(json!([x, y, color_to_hex(c)]));
                            }
                        }
                    }
                }
                Some((
                    ToolCallResult::json(&json!({
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "count": pixels.len(),
                        "pixels": pixels
                    })),
                    false,
                ))
            } else {
                let mut rows = Vec::with_capacity(rect.h as usize);
                for y in rect.y..(rect.y + rect.h) {
                    let mut row = Vec::with_capacity(rect.w as usize);
                    for x in rect.x..(rect.x + rect.w) {
                        let c = src_buf
                            .get_pixel(x as usize, y as usize)
                            .unwrap_or_default();
                        row.push(color_to_hex(c));
                    }
                    rows.push(row);
                }
                Some((
                    ToolCallResult::json(&json!({
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "rows": rows
                    })),
                    false,
                ))
            }
        }
        "anim_render_frame" => {
            let proj = store.current();
            let anim_idx = args
                .get("animation_index")
                .and_then(|v| v.as_u64())
                .map(|i| i as usize)
                .unwrap_or_else(|| proj.animations.active());
            let frame_idx = args
                .get("frame_index")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let scale = args
                .get("scale")
                .and_then(|v| v.as_u64())
                .unwrap_or(4)
                .clamp(1, 16) as usize;

            let Some(seq) = proj.animations.get(anim_idx) else {
                return Some((
                    ToolCallResult::error(format!("animation_index {anim_idx} out of range")),
                    false,
                ));
            };
            let Some(frame) = seq.frame(frame_idx) else {
                return Some((
                    ToolCallResult::error(format!(
                        "frame_index {frame_idx} out of range (len={})",
                        seq.len()
                    )),
                    false,
                ));
            };
            let (cw, ch) = proj.layers.canvas_size();
            let full = Rect2i::new(0, 0, cw as i32, ch as i32);
            let rect = frame.region.rect.intersection(full);
            if rect.is_empty() {
                return Some((
                    ToolCallResult::error("frame region is outside canvas"),
                    false,
                ));
            }
            let comp = proj.layers.composite_layers(&proj.tile_palette);
            let (out_w, out_h, rgba) =
                render_region_rgba(&comp, rect, scale, false, false, proj.tile_size);
            match encode_png(out_w, out_h, &rgba) {
                Ok(png_bytes) => {
                    let meta = json!({
                        "animation": seq.name(),
                        "frame_index": frame_idx,
                        "delay_ms": seq.effective_delay_ms(frame_idx),
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "scale": scale
                    });
                    Some((ToolCallResult::image_png(&png_bytes, Some(meta)), false))
                }
                Err(e) => Some((
                    ToolCallResult::error(format!("PNG encode failed: {e}")),
                    false,
                )),
            }
        }
        _ => None,
    }
}

/// Encode the entire active project's composite canvas to PNG bytes (used by resources).
pub fn encode_project_preview_png(project: &ProjectSession) -> Result<Vec<u8>, String> {
    let comp = project.layers.composite_layers(&project.tile_palette);
    encode_png(comp.width(), comp.height(), comp.as_bytes()).map_err(|e| format!("{e}"))
}

fn get_source_buffer(proj: &ProjectSession, args: &Value) -> Result<PixelBuffer, String> {
    if args.get("layer_id").is_some() || args.get("layer_name").is_some() {
        let id = resolve_layer_id(proj, args)?;
        let layer = proj
            .layers
            .layer(id)
            .ok_or_else(|| format!("layer {} not found", id.as_u64()))?;
        Ok(layer.buffer.duplicate())
    } else {
        Ok(proj.layers.composite_layers(&proj.tile_palette))
    }
}

fn render_region_rgba(
    src: &PixelBuffer,
    rect: Rect2i,
    scale: usize,
    checkerboard: bool,
    grid: bool,
    tile_size: crate::core::tilemap::TileSize,
) -> (usize, usize, Vec<u8>) {
    let rw = rect.w as usize;
    let rh = rect.h as usize;
    let out_w = rw * scale;
    let out_h = rh * scale;
    let mut out = vec![0u8; out_w * out_h * 4];

    for py in 0..rh {
        for px in 0..rw {
            let cx = rect.x as usize + px;
            let cy = rect.y as usize + py;
            let c = src.get_pixel(cx, cy).unwrap_or_default();
            let pixel = if checkerboard && c.a < 255 {
                let bg = if ((cx / 4) + (cy / 4)) % 2 == 0 {
                    [204u8, 204, 204, 255]
                } else {
                    [153u8, 153, 153, 255]
                };
                let a = c.a as f32 / 255.0;
                let inv = 1.0 - a;
                [
                    (c.r as f32 * a + bg[0] as f32 * inv).round() as u8,
                    (c.g as f32 * a + bg[1] as f32 * inv).round() as u8,
                    (c.b as f32 * a + bg[2] as f32 * inv).round() as u8,
                    255,
                ]
            } else {
                [c.r, c.g, c.b, c.a]
            };

            let is_tile_x = grid && scale >= 2 && tile_size.w > 0 && cx % tile_size.w as usize == 0;
            let is_tile_y = grid && scale >= 2 && tile_size.h > 0 && cy % tile_size.h as usize == 0;

            for sy in 0..scale {
                for sx in 0..scale {
                    let ox = px * scale + sx;
                    let oy = py * scale + sy;
                    let idx = (oy * out_w + ox) * 4;
                    if (is_tile_x && sx == 0) || (is_tile_y && sy == 0) {
                        // Subtle dark-cyan grid line
                        out[idx] = (pixel[0] as u16 / 2 + 40) as u8;
                        out[idx + 1] = (pixel[1] as u16 / 2 + 90) as u8;
                        out[idx + 2] = (pixel[2] as u16 / 2 + 110) as u8;
                        out[idx + 3] = 255;
                    } else {
                        out[idx..idx + 4].copy_from_slice(&pixel);
                    }
                }
            }
        }
    }
    (out_w, out_h, out)
}
