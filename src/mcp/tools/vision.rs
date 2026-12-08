//! Visual inspection tools: PNG canvas snapshots (for multimodal AI vision)
//! and exact pixel reading.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::png_codec::encode_png;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{color_to_hex, parse_region_or_rect, region_grid_json, resolve_layer_id};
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
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Optional region cell {col, row} (takes precedence over rect)."
                    },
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
            description: "Read exact RGBA pixel values (hex strings #rrggbbaa) from the composite canvas or a specific layer within a region {col, row} or rectangle.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Optional region cell {col, row} (takes precedence over rect)."
                    },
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
            name: "canvas_inspect_ascii",
            description: "Inspect exact pixel layout and exact hex colors as a compact 2D ASCII character grid + color legend ('.' = transparent; A-Z/a-z/0-9 assigned by color frequency). Ideal for pixel-exact AI inspection alongside canvas_snapshot.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Optional region cell {col, row} (takes precedence over rect)."
                    },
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
            name: "canvas_analyze",
            description: "Analyze canvas structure: region grid, tight non-transparent bounding box, opaque/transparent pixel counts, top color histogram, and list of occupied (non-empty) region cells.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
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
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "max_colors": { "type": "integer", "minimum": 1, "maximum": 256, "description": "Maximum colors in histogram (default: 32)." }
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
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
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
                        "image_height": out_h,
                        "tile_size": { "width": proj.tile_size.w, "height": proj.tile_size.h },
                        "region_grid": region_grid_json(cw, ch, proj.tile_size)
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
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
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
        "canvas_inspect_ascii" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let has_region = args.get("region").is_some_and(|v| !v.is_null());
            let has_rect = args.get("rect").is_some_and(|v| !v.is_null());
            if !has_region && !has_rect && (cw > 64 || ch > 64) {
                return Some((
                    ToolCallResult::error(format!(
                        "canvas ({cw}x{ch}) is larger than 64x64; pass 'region' ({{col, row}}) or 'rect' ({{x, y, width, height}}) to inspect a sub-area"
                    )),
                    false,
                ));
            }
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let area = (rect.w as usize).saturating_mul(rect.h as usize);
            if area > 16384 {
                return Some((
                    ToolCallResult::error(format!(
                        "inspection area ({}x{} = {area} px) exceeds 128x128 (16384 px) limit; pass a smaller 'region' or 'rect'",
                        rect.w, rect.h
                    )),
                    false,
                ));
            }
            let src_buf = match get_source_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };

            let mut color_counts: HashMap<[u8; 4], usize> = HashMap::new();
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            let mut non_transparent = 0usize;

            for py in rect.y..(rect.y + rect.h) {
                for px in rect.x..(rect.x + rect.w) {
                    if let Some(c) = src_buf.get_pixel(px as usize, py as usize) {
                        if c.a > 0 {
                            non_transparent += 1;
                            *color_counts.entry([c.r, c.g, c.b, c.a]).or_insert(0) += 1;
                            min_x = min_x.min(px);
                            min_y = min_y.min(py);
                            max_x = max_x.max(px);
                            max_y = max_y.max(py);
                        }
                    }
                }
            }

            let mut sorted_colors: Vec<([u8; 4], usize)> = color_counts.into_iter().collect();
            sorted_colors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            const SYMBOLS: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*()-_=+[]{}|;:,<>?/~";
            let mut color_to_char: HashMap<[u8; 4], char> = HashMap::new();
            let mut legend = serde_json::Map::new();
            let mut overflow = false;
            for (idx, (rgba, count)) in sorted_colors.iter().enumerate() {
                let ch = if idx < SYMBOLS.len() - 1 {
                    SYMBOLS[idx] as char
                } else {
                    overflow = true;
                    '~'
                };
                color_to_char.insert(*rgba, ch);
                if idx < SYMBOLS.len() - 1 {
                    let c = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
                    legend.insert(
                        ch.to_string(),
                        json!({ "hex": color_to_hex(c), "count": count }),
                    );
                }
            }

            let mut rows = Vec::with_capacity(rect.h as usize);
            for py in rect.y..(rect.y + rect.h) {
                let mut line = String::with_capacity(rect.w as usize);
                for px in rect.x..(rect.x + rect.w) {
                    let c = src_buf
                        .get_pixel(px as usize, py as usize)
                        .unwrap_or_default();
                    if c.a == 0 {
                        line.push('.');
                    } else {
                        let ch = color_to_char
                            .get(&[c.r, c.g, c.b, c.a])
                            .copied()
                            .unwrap_or('~');
                        line.push(ch);
                    }
                }
                rows.push(line);
            }

            let bbox = if non_transparent > 0 {
                json!({
                    "x": min_x,
                    "y": min_y,
                    "width": max_x - min_x + 1,
                    "height": max_y - min_y + 1
                })
            } else {
                Value::Null
            };

            let mut payload = json!({
                "origin": { "x": rect.x, "y": rect.y },
                "width": rect.w,
                "height": rect.h,
                "non_transparent_pixels": non_transparent,
                "unique_colors": sorted_colors.len(),
                "bounding_box": bbox,
                "legend": legend,
                "rows": rows
            });
            if overflow {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "warning".to_owned(),
                        json!("more than 88 unique colors; least frequent colors mapped to '~'"),
                    );
                }
            }
            Some((ToolCallResult::json(&payload), false))
        }
        "canvas_analyze" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let max_colors = args
                .get("max_colors")
                .and_then(|v| v.as_u64())
                .unwrap_or(32)
                .clamp(1, 256) as usize;
            let src_buf = match get_source_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };

            let mut color_counts: HashMap<[u8; 4], usize> = HashMap::new();
            let mut opaque_pixels = 0usize;
            let mut transparent_pixels = 0usize;
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;

            for py in rect.y..(rect.y + rect.h) {
                for px in rect.x..(rect.x + rect.w) {
                    if let Some(c) = src_buf.get_pixel(px as usize, py as usize) {
                        if c.a > 0 {
                            opaque_pixels += 1;
                            *color_counts.entry([c.r, c.g, c.b, c.a]).or_insert(0) += 1;
                            min_x = min_x.min(px);
                            min_y = min_y.min(py);
                            max_x = max_x.max(px);
                            max_y = max_y.max(py);
                        } else {
                            transparent_pixels += 1;
                        }
                    }
                }
            }

            let unique_colors = color_counts.len();
            let mut sorted_colors: Vec<([u8; 4], usize)> = color_counts.into_iter().collect();
            sorted_colors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            sorted_colors.truncate(max_colors);

            let denom = opaque_pixels.max(1) as f64;
            let histogram: Vec<Value> = sorted_colors
                .iter()
                .map(|(rgba, count)| {
                    let c = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
                    let pct = ((*count as f64) * 10000.0 / denom).round() / 100.0;
                    json!({
                        "hex": color_to_hex(c),
                        "r": c.r,
                        "g": c.g,
                        "b": c.b,
                        "a": c.a,
                        "count": count,
                        "percent": pct
                    })
                })
                .collect();

            let tw = proj.tile_size.w.max(1) as usize;
            let th = proj.tile_size.h.max(1) as usize;
            let grid_cols = cw.div_ceil(tw);
            let grid_rows = ch.div_ceil(th);
            let mut occupied_regions = Vec::new();
            let mut total_occupied = 0usize;
            for row in 0..grid_rows {
                for col in 0..grid_cols {
                    let rx = col * tw;
                    let ry = row * th;
                    let rw = tw.min(cw.saturating_sub(rx));
                    let rh = th.min(ch.saturating_sub(ry));
                    if rw == 0 || rh == 0 {
                        continue;
                    }
                    let mut pcount = 0usize;
                    let mut rmin_x = usize::MAX;
                    let mut rmin_y = usize::MAX;
                    let mut rmax_x = 0usize;
                    let mut rmax_y = 0usize;
                    for py in ry..(ry + rh) {
                        for px in rx..(rx + rw) {
                            if let Some(c) = src_buf.get_pixel(px, py) {
                                if c.a > 0 {
                                    pcount += 1;
                                    rmin_x = rmin_x.min(px);
                                    rmin_y = rmin_y.min(py);
                                    rmax_x = rmax_x.max(px);
                                    rmax_y = rmax_y.max(py);
                                }
                            }
                        }
                    }
                    if pcount > 0 {
                        total_occupied += 1;
                        if occupied_regions.len() < 512 {
                            occupied_regions.push(json!({
                                "col": col,
                                "row": row,
                                "region_index": row * grid_cols + col,
                                "x": rx,
                                "y": ry,
                                "width": rw,
                                "height": rh,
                                "pixel_count": pcount,
                                "bbox": {
                                    "x": rmin_x,
                                    "y": rmin_y,
                                    "width": rmax_x - rmin_x + 1,
                                    "height": rmax_y - rmin_y + 1
                                }
                            }));
                        }
                    }
                }
            }

            let bbox = if opaque_pixels > 0 {
                json!({
                    "x": min_x,
                    "y": min_y,
                    "width": max_x - min_x + 1,
                    "height": max_y - min_y + 1
                })
            } else {
                Value::Null
            };

            Some((
                ToolCallResult::json(&json!({
                    "canvas": { "width": cw, "height": ch },
                    "tile_size": { "width": proj.tile_size.w, "height": proj.tile_size.h },
                    "region_grid": region_grid_json(cw, ch, proj.tile_size),
                    "analyzed_rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                    "bounding_box": bbox,
                    "opaque_pixels": opaque_pixels,
                    "transparent_pixels": transparent_pixels,
                    "unique_colors": unique_colors,
                    "color_histogram": histogram,
                    "occupied_regions": occupied_regions,
                    "total_occupied_regions": total_occupied
                })),
                false,
            ))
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
