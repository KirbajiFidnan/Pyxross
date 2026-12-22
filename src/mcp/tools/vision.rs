//! Visual inspection tools: PNG canvas snapshots (for multimodal AI vision)
//! and exact pixel reading.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::core::assist::workflow::{
    compare_regions, compute_overlay_grid, compute_silhouette_profile, format_ascii_grid,
    AsciiGridMode, PaletteSymbolMap,
};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::png_codec::encode_png;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{color_to_hex, parse_region_or_rect, region_grid_json, resolve_layer_id};
use crate::ui::project::{ProjectSession, ProjectStore};

const MAX_RENDER_OUTPUT_PIXELS: usize = 16_777_216;
const MAX_SPARSE_READ_PIXELS: usize = 65_536;
const MAX_SILHOUETTE_AREA: usize = 1_048_576;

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
            description: "Inspect exact pixel layout and exact hex colors as a compact 2D ASCII character grid + color legend ('.' = transparent). Supports optional spaced tokens, coordinate rulers, binary mask mode, and sheet-wide persistent project palette symbols.",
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
                    "spaced": { "type": "boolean", "description": "Insert a single space between pixel symbols so tokenizers do not merge adjacent pixels (default: false)." },
                    "rulers": { "type": "boolean", "description": "Prepend column ruler (x % 10) and 3-char right-aligned row numbers (default: false)." },
                    "mode": { "type": "string", "enum": ["color", "mask"], "description": "Output mode: 'color' (default) or 'mask' ('#' opaque, '.' transparent)." },
                    "use_project_symbols": { "type": "boolean", "description": "Use persistent sheet-wide project palette symbol map; unmapped opaque pixels emit '?' (default: false)." },
                    "auto_assign_symbols": { "type": "boolean", "description": "When use_project_symbols is true, auto-assign any unmapped colors in the inspected rect into the project symbol map before formatting (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "canvas_silhouette_profile",
            description: "Compute a scanline-by-scanline silhouette width and span profile of opaque pixels inside a region or rect, including compact summary lines.",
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
            name: "canvas_overlay",
            description: "Compute an ASCII silhouette overlay and IoU comparing two equal-sized regions/rects across layers or composite ('.'=neither, 'A'=only_a, 'B'=only_b, '*'=both).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "region_a": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect_a": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "layer_a_id": { "type": "integer" },
                    "layer_a_name": { "type": "string" },
                    "region_b": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect_b": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "layer_b_id": { "type": "integer" },
                    "layer_b_name": { "type": "string" },
                    "spaced": { "type": "boolean", "description": "Insert spaces between symbols (default: true)." },
                    "rulers": { "type": "boolean", "description": "Include column/row coordinate rulers (default: true)." }
                }
            }),
        },
        ToolDef {
            name: "canvas_compare",
            description: "Compare two equal-sized regions/rects pixel-by-pixel across layers or composite, returning exact match ratio, alpha/color diff counts, silhouette IoU, and sample differing coordinates.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "region_a": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect_a": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "layer_a_id": { "type": "integer" },
                    "layer_a_name": { "type": "string" },
                    "region_b": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "rect_b": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "layer_b_id": { "type": "integer" },
                    "layer_b_name": { "type": "string" }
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

            let (effective_scale, out_w, out_h, rgba) =
                match render_region_rgba(&src_buf, rect, scale, checker, grid, proj.tile_size) {
                    Ok(rendered) => rendered,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                };
            match encode_png(out_w, out_h, &rgba) {
                Ok(png_bytes) => {
                    let meta = json!({
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "scale": effective_scale,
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

            let area = (rect.w.max(0) as usize).saturating_mul(rect.h.max(0) as usize);
            if !non_transparent && area > 16384 {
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
                                if pixels.len() >= MAX_SPARSE_READ_PIXELS {
                                    return Some((
                                        ToolCallResult::error(format!(
                                            "non-transparent pixel count exceeds {MAX_SPARSE_READ_PIXELS} limit; pass a smaller rect or region"
                                        )),
                                        false,
                                    ));
                                }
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
            let spaced = args
                .get("spaced")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let rulers = args
                .get("rulers")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let use_project_symbols = args
                .get("use_project_symbols")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let auto_assign_symbols = args
                .get("auto_assign_symbols")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mode_str = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("color");
            let grid_mode = match mode_str.to_ascii_lowercase().as_str() {
                "color" => AsciiGridMode::Color,
                "mask" => AsciiGridMode::Mask,
                other => {
                    return Some((
                        ToolCallResult::error(format!(
                            "invalid mode '{other}' (expected 'color' or 'mask')"
                        )),
                        false,
                    ));
                }
            };

            let proj = store.current_mut();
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

            if spaced || rulers || use_project_symbols || grid_mode == AsciiGridMode::Mask {
                let mut mutated = false;
                let out = if use_project_symbols {
                    if auto_assign_symbols {
                        let before_len = proj.assist.palette_symbols.symbols.len();
                        proj.assist.palette_symbols.ensure_from_buffer(&src_buf, rect);
                        if proj.assist.palette_symbols.symbols.len() > before_len {
                            proj.mark_dirty();
                            mutated = true;
                        }
                    }
                    format_ascii_grid(
                        &src_buf,
                        rect,
                        &proj.assist.palette_symbols,
                        spaced,
                        rulers,
                        grid_mode,
                    )
                } else {
                    let mut local_map = PaletteSymbolMap::default();
                    if grid_mode == AsciiGridMode::Color {
                        const LOCAL_SYMBOLS: &[u8] =
                            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!@#$%^&*()-_=+[]{}|;:,<>/";
                        for (idx, (rgba, _)) in sorted_colors.iter().enumerate() {
                            if let Some(&sym_byte) = LOCAL_SYMBOLS.get(idx) {
                                local_map.symbols.insert(sym_byte as char, *rgba);
                            }
                        }
                    }
                    format_ascii_grid(&src_buf, rect, &local_map, spaced, rulers, grid_mode)
                };

                let mut legend = serde_json::Map::new();
                for (ch, (rgba, count, label)) in out.legend {
                    let c = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
                    let mut entry = json!({ "hex": color_to_hex(c), "count": count });
                    if let Some(lbl) = label {
                        entry["label"] = json!(lbl);
                    }
                    legend.insert(ch.to_string(), entry);
                }

                let payload = json!({
                    "origin": { "x": rect.x, "y": rect.y },
                    "width": rect.w,
                    "height": rect.h,
                    "non_transparent_pixels": non_transparent,
                    "unique_colors": sorted_colors.len(),
                    "bounding_box": bbox,
                    "legend": legend,
                    "rows": out.rows,
                    "grid": out.grid,
                    "unmapped_count": out.unmapped_count,
                    "unmapped_coords": out.unmapped_coords
                });
                return Some((ToolCallResult::json(&payload), mutated));
            }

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

            let grid = rows.join("\n");
            let mut payload = json!({
                "origin": { "x": rect.x, "y": rect.y },
                "width": rect.w,
                "height": rect.h,
                "non_transparent_pixels": non_transparent,
                "unique_colors": sorted_colors.len(),
                "bounding_box": bbox,
                "legend": legend,
                "rows": rows,
                "grid": grid,
                "unmapped_count": 0,
                "unmapped_coords": []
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
        "canvas_silhouette_profile" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let area = (rect.w.max(0) as usize).saturating_mul(rect.h.max(0) as usize);
            if area > MAX_SILHOUETTE_AREA {
                return Some((
                    ToolCallResult::error(format!(
                        "silhouette profile area ({}x{} = {area} px) exceeds 1024x1024 ({MAX_SILHOUETTE_AREA} px) limit; pass a smaller 'region' or 'rect'",
                        rect.w, rect.h
                    )),
                    false,
                ));
            }
            let src_buf = match get_source_buffer(proj, args) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let profile = compute_silhouette_profile(&src_buf, rect);
            let summary_lines: Vec<String> = profile
                .rows
                .iter()
                .map(|r| format!("y={}: x={}..{} (w={})", r.y, r.x_min, r.x_max, r.width))
                .collect();
            Some((
                ToolCallResult::json(&json!({
                    "rect": {
                        "x": profile.rect[0],
                        "y": profile.rect[1],
                        "width": profile.rect[2],
                        "height": profile.rect[3]
                    },
                    "min_y": profile.min_y,
                    "max_y": profile.max_y,
                    "max_width": profile.max_width,
                    "total_opaque": profile.total_opaque,
                    "rows": profile.rows,
                    "summary_lines": summary_lines
                })),
                false,
            ))
        }
        "canvas_overlay" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect_a = match parse_prefixed_region_or_rect(
                args,
                "region_a",
                "rect_a",
                cw,
                ch,
                proj.tile_size,
            ) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let rect_b = match parse_prefixed_region_or_rect(
                args,
                "region_b",
                "rect_b",
                cw,
                ch,
                proj.tile_size,
            ) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let area = (rect_a.w as usize).saturating_mul(rect_a.h as usize);
            if area > 16384 {
                return Some((
                    ToolCallResult::error(format!(
                        "overlay area ({}x{} = {area} px) exceeds 128x128 (16384 px) limit; pass smaller regions or rects",
                        rect_a.w, rect_a.h
                    )),
                    false,
                ));
            }
            let buf_a = match get_prefixed_source_buffer(proj, args, "layer_a_id", "layer_a_name") {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let buf_b = match get_prefixed_source_buffer(proj, args, "layer_b_id", "layer_b_name") {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let spaced = args
                .get("spaced")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let rulers = args
                .get("rulers")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            match compute_overlay_grid(&buf_a, rect_a, &buf_b, rect_b, spaced, rulers) {
                Ok(report) => Some((
                    ToolCallResult::json(&json!({
                        "rect_a": { "x": rect_a.x, "y": rect_a.y, "width": rect_a.w, "height": rect_a.h },
                        "rect_b": { "x": rect_b.x, "y": rect_b.y, "width": rect_b.w, "height": rect_b.h },
                        "width": report.width,
                        "height": report.height,
                        "only_a": report.only_a,
                        "only_b": report.only_b,
                        "both": report.both,
                        "neither": report.neither,
                        "iou": report.iou,
                        "legend": {
                            ".": "neither",
                            "A": "only_a",
                            "B": "only_b",
                            "*": "both"
                        },
                        "legend_note": "\".\"=neither, \"A\"=only_a, \"B\"=only_b, \"*\"=both",
                        "rows": report.rows,
                        "grid": report.grid
                    })),
                    false,
                )),
                Err(e) => Some((ToolCallResult::error(e), false)),
            }
        }
        "canvas_compare" => {
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect_a = match parse_prefixed_region_or_rect(
                args,
                "region_a",
                "rect_a",
                cw,
                ch,
                proj.tile_size,
            ) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let rect_b = match parse_prefixed_region_or_rect(
                args,
                "region_b",
                "rect_b",
                cw,
                ch,
                proj.tile_size,
            ) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            const MAX_COMPARE_AREA: usize = 262_144;
            let area_a = (rect_a.w.max(0) as usize).saturating_mul(rect_a.h.max(0) as usize);
            let area_b = (rect_b.w.max(0) as usize).saturating_mul(rect_b.h.max(0) as usize);
            if area_a > MAX_COMPARE_AREA || area_b > MAX_COMPARE_AREA {
                return Some((
                    ToolCallResult::error(format!(
                        "comparison area exceeds 512x512 ({MAX_COMPARE_AREA} px) limit (rect_a: {}x{} = {area_a} px, rect_b: {}x{} = {area_b} px); pass smaller regions or rects",
                        rect_a.w, rect_a.h, rect_b.w, rect_b.h
                    )),
                    false,
                ));
            }
            let buf_a = match get_prefixed_source_buffer(proj, args, "layer_a_id", "layer_a_name") {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let buf_b = match get_prefixed_source_buffer(proj, args, "layer_b_id", "layer_b_name") {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            match compare_regions(&buf_a, rect_a, &buf_b, rect_b) {
                Ok(report) => Some((
                    ToolCallResult::json(&json!({
                        "rect_a": { "x": rect_a.x, "y": rect_a.y, "width": rect_a.w, "height": rect_a.h },
                        "rect_b": { "x": rect_b.x, "y": rect_b.y, "width": rect_b.w, "height": rect_b.h },
                        "width": report.width,
                        "height": report.height,
                        "total_pixels": report.total_pixels,
                        "exact_matches": report.exact_matches,
                        "differing_pixels": report.differing_pixels,
                        "alpha_diffs": report.alpha_diffs,
                        "color_diffs": report.color_diffs,
                        "exact_match_ratio": report.exact_match_ratio,
                        "silhouette_iou": report.silhouette_iou,
                        "sample_diffs": report.sample_diffs
                    })),
                    false,
                )),
                Err(e) => Some((ToolCallResult::error(e), false)),
            }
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
            let (effective_scale, out_w, out_h, rgba) =
                match render_region_rgba(&comp, rect, scale, false, false, proj.tile_size) {
                    Ok(rendered) => rendered,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                };
            match encode_png(out_w, out_h, &rgba) {
                Ok(png_bytes) => {
                    let meta = json!({
                        "animation": seq.name(),
                        "frame_index": frame_idx,
                        "delay_ms": seq.effective_delay_ms(frame_idx),
                        "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                        "scale": effective_scale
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
    if args.get("layer_id").is_some_and(|v| !v.is_null())
        || args.get("layer_name").is_some_and(|v| !v.is_null())
    {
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

fn get_prefixed_source_buffer(
    proj: &ProjectSession,
    args: &Value,
    layer_id_key: &str,
    layer_name_key: &str,
) -> Result<PixelBuffer, String> {
    let id_val = args.get(layer_id_key).filter(|v| !v.is_null());
    let name_val = args.get(layer_name_key).filter(|v| !v.is_null());
    if id_val.is_some() || name_val.is_some() {
        let mut sub = serde_json::Map::new();
        if let Some(v) = id_val {
            sub.insert("layer_id".to_owned(), v.clone());
        }
        if let Some(v) = name_val {
            sub.insert("layer_name".to_owned(), v.clone());
        }
        let id = resolve_layer_id(proj, &Value::Object(sub))?;
        let layer = proj
            .layers
            .layer(id)
            .ok_or_else(|| format!("layer {} not found", id.as_u64()))?;
        Ok(layer.buffer.duplicate())
    } else {
        Ok(proj.layers.composite_layers(&proj.tile_palette))
    }
}

fn clamp_render_scale(rw: usize, rh: usize, requested_scale: usize) -> Option<usize> {
    if rw == 0 || rh == 0 || requested_scale == 0 {
        return None;
    }
    let base_pixels = rw.checked_mul(rh)?;
    if base_pixels > MAX_RENDER_OUTPUT_PIXELS {
        return None;
    }
    let max_sq = MAX_RENDER_OUTPUT_PIXELS / base_pixels;
    let mut max_scale = (max_sq as f64).sqrt() as usize;
    while max_scale
        .checked_add(1)
        .and_then(|s| s.checked_mul(s))
        .is_some_and(|sq| sq <= max_sq)
    {
        max_scale += 1;
    }
    while max_scale
        .checked_mul(max_scale)
        .is_none_or(|sq| sq > max_sq)
    {
        max_scale -= 1;
    }
    Some(requested_scale.min(max_scale).max(1))
}

fn render_region_rgba(
    src: &PixelBuffer,
    rect: Rect2i,
    scale: usize,
    checkerboard: bool,
    grid: bool,
    tile_size: crate::core::tilemap::TileSize,
) -> Result<(usize, usize, usize, Vec<u8>), String> {
    if rect.is_empty() || scale == 0 {
        return Err("render region is empty or scale is zero".to_owned());
    }
    let rw = rect.w as usize;
    let rh = rect.h as usize;
    let effective_scale = clamp_render_scale(rw, rh, scale).ok_or_else(|| {
        format!(
            "render region {rw}x{rh} exceeds maximum {MAX_RENDER_OUTPUT_PIXELS} pixels even at scale=1"
        )
    })?;
    let out_w = rw
        .checked_mul(effective_scale)
        .ok_or_else(|| "render output width overflow".to_owned())?;
    let out_h = rh
        .checked_mul(effective_scale)
        .ok_or_else(|| "render output height overflow".to_owned())?;
    let byte_len = out_w
        .checked_mul(out_h)
        .filter(|&px| px <= MAX_RENDER_OUTPUT_PIXELS)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "render output exceeds pixel budget".to_owned())?;
    let mut out = vec![0u8; byte_len];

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

            let is_tile_x =
                grid && effective_scale >= 2 && tile_size.w > 0 && cx % tile_size.w as usize == 0;
            let is_tile_y =
                grid && effective_scale >= 2 && tile_size.h > 0 && cy % tile_size.h as usize == 0;

            for sy in 0..effective_scale {
                for sx in 0..effective_scale {
                    let ox = px * effective_scale + sx;
                    let oy = py * effective_scale + sy;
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
    Ok((effective_scale, out_w, out_h, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tilemap::TileSize;

    fn make_store(w: usize, h: usize, tw: u32, th: u32) -> ProjectStore {
        let mut store = ProjectStore::default();
        let _ = store.new_project("VisionTest", w, h);
        store.current_mut().tile_size = TileSize::new(tw, th);
        store
    }

    fn call_json(store: &mut ProjectStore, name: &str, args: Value) -> Value {
        let (res, _) = handle(store, name, &args).expect("tool should be handled");
        assert!(!res.is_error, "tool {name} errored: {:?}", res.content);
        let text = match &res.content[0] {
            crate::mcp::protocol::ContentBlock::Text { text } => text,
            _ => panic!("expected text content"),
        };
        serde_json::from_str(text).expect("valid JSON")
    }

    #[test]
    fn ascii_inspect_modes_rulers_and_project_symbols() {
        let mut store = make_store(16, 8, 8, 8);
        let red = Color::rgba(0xff, 0x00, 0x00, 0xff);
        let blue = Color::rgba(0x11, 0x22, 0x33, 0xff);
        {
            let buf = &mut store.current_mut().layers.active_layer_mut().buffer;
            buf.set_pixel(1, 0, blue);
            buf.set_pixel(2, 0, blue);
            buf.set_pixel(1, 1, red);
        }

        // Default backward-compatible mode
        let def = call_json(&mut store, "canvas_inspect_ascii", json!({ "region": { "col": 0, "row": 0 } }));
        assert_eq!(def["legend"]["A"]["hex"], "#112233ff");
        assert_eq!(def["legend"]["B"]["hex"], "#ff0000ff");
        assert_eq!(def["rows"][0], ".AA.....");
        assert_eq!(def["unmapped_count"], 0);
        assert!(def["grid"].as_str().unwrap().starts_with(".AA.....
"));

        // Spaced + rulers mode
        let sr = call_json(
            &mut store,
            "canvas_inspect_ascii",
            json!({ "region": { "col": 0, "row": 0 }, "spaced": true, "rulers": true }),
        );
        assert_eq!(sr["rows"][0], ". A A . . . . .");
        assert!(sr["grid"].as_str().unwrap().contains("0 1 2 3 4 5 6 7"));
        assert!(sr["grid"].as_str().unwrap().contains("  0 . A A . . . . ."));

        // Mask mode
        let mask = call_json(
            &mut store,
            "canvas_inspect_ascii",
            json!({ "region": { "col": 0, "row": 0 }, "mode": "mask" }),
        );
        assert_eq!(mask["rows"][0], ".##.....");
        assert_eq!(mask["rows"][1], ".#......");

        // Project symbols without auto_assign -> unmapped '?'
        let unmapped = call_json(
            &mut store,
            "canvas_inspect_ascii",
            json!({ "region": { "col": 0, "row": 0 }, "use_project_symbols": true }),
        );
        assert_eq!(unmapped["unmapped_count"], 3);
        assert_eq!(unmapped["rows"][0], ".??.....");

        // Project symbols with auto_assign_symbols: true -> populates map, marks dirty & returns mutated=true
        store.current_mut().mark_saved();
        let (assigned_res, assigned_mut) = handle(
            &mut store,
            "canvas_inspect_ascii",
            &json!({
                "region": { "col": 0, "row": 0 },
                "use_project_symbols": true,
                "auto_assign_symbols": true
            }),
        )
        .unwrap();
        assert!(!assigned_res.is_error);
        assert!(assigned_mut);
        assert!(store.current().is_dirty());
        let assigned: Value = serde_json::from_str(
            assigned_res.to_value()["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(assigned["unmapped_count"], 0);
        assert!(!store.current().assist.palette_symbols.is_empty());

        // Repeat auto_assign_symbols call when no new symbols are added -> mutated=false
        store.current_mut().mark_saved();
        let (repeat_res, repeat_mut) = handle(
            &mut store,
            "canvas_inspect_ascii",
            &json!({
                "region": { "col": 0, "row": 0 },
                "use_project_symbols": true,
                "auto_assign_symbols": true
            }),
        )
        .unwrap();
        assert!(!repeat_res.is_error);
        assert!(!repeat_mut);
        assert!(!store.current().is_dirty());
        // Subsequent call without auto_assign now resolves all colors
        let persisted = call_json(
            &mut store,
            "canvas_inspect_ascii",
            json!({ "region": { "col": 0, "row": 0 }, "use_project_symbols": true }),
        );
        assert_eq!(persisted["unmapped_count"], 0);
        assert_eq!(persisted["rows"], assigned["rows"]);
    }

    #[test]
    fn silhouette_profile_overlay_and_compare() {
        let mut store = make_store(16, 8, 8, 8);
        let red = Color::rgba(0xff, 0x00, 0x00, 0xff);
        let green = Color::rgba(0x00, 0xff, 0x00, 0xff);
        {
            let buf = &mut store.current_mut().layers.active_layer_mut().buffer;
            // Region (0,0): x=2..=5 at y=1 (width 4)
            for x in 2..=5 {
                buf.set_pixel(x, 1, red);
            }
            // Region (1,0): x=10..=13 (local 2..=5) at y=1, with pixel at local x=2 green and extra at local x=6
            buf.set_pixel(10, 1, green);
            for x in 11..=14 {
                buf.set_pixel(x, 1, red);
            }
        }

        let prof = call_json(
            &mut store,
            "canvas_silhouette_profile",
            json!({ "region": { "col": 0, "row": 0 } }),
        );
        assert_eq!(prof["min_y"], 1);
        assert_eq!(prof["max_y"], 1);
        assert_eq!(prof["max_width"], 4);
        assert_eq!(prof["total_opaque"], 4);
        assert_eq!(prof["summary_lines"][0], "y=1: x=2..5 (w=4)");

        let overlay = call_json(
            &mut store,
            "canvas_overlay",
            json!({
                "region_a": { "col": 0, "row": 0 },
                "region_b": { "col": 1, "row": 0 }
            }),
        );
        assert_eq!(overlay["both"], 4);
        assert_eq!(overlay["only_a"], 0);
        assert_eq!(overlay["only_b"], 1);
        assert!((overlay["iou"].as_f64().unwrap() - 0.8).abs() < 1e-5);
        assert!(overlay["grid"].as_str().unwrap().contains("* * * * B"));

        let cmp = call_json(
            &mut store,
            "canvas_compare",
            json!({
                "region_a": { "col": 0, "row": 0 },
                "region_b": { "col": 1, "row": 0 }
            }),
        );
        assert_eq!(cmp["total_pixels"], 64);
        assert_eq!(cmp["differing_pixels"], 2);
        assert_eq!(cmp["color_diffs"], 1);
        assert_eq!(cmp["alpha_diffs"], 1);
        assert!((cmp["silhouette_iou"].as_f64().unwrap() - 0.8).abs() < 1e-5);

        // Oversized canvas_compare area guard (> 262144 px)
        let mut big_store = make_store(600, 600, 16, 16);
        let (big_res, big_mut) = handle(
            &mut big_store,
            "canvas_compare",
            &json!({
                "rect_a": { "x": 0, "y": 0, "width": 513, "height": 512 },
                "rect_b": { "x": 0, "y": 0, "width": 513, "height": 512 }
            }),
        )
        .unwrap();
        assert!(big_res.is_error);
        assert!(!big_mut);
    }

    #[test]
    fn render_region_rgba_clamps_scale_and_guards_sparse_read_and_silhouette() {
        // 1. Scale clamping: 4096x4096 with scale=16 clamps to scale=1 (64 MiB), 4097x4096 errors.
        assert_eq!(clamp_render_scale(4096, 4096, 16), Some(1));
        assert_eq!(clamp_render_scale(2048, 2048, 16), Some(2));
        assert_eq!(clamp_render_scale(4097, 4096, 1), None);

        let buf = PixelBuffer::new(4096, 4096);
        let (eff_scale, ow, oh, rgba) = render_region_rgba(
            &buf,
            Rect2i::new(0, 0, 4096, 4096),
            16,
            false,
            false,
            TileSize::new(16, 16),
        )
        .expect("4096x4096 should clamp to scale=1");
        assert_eq!(eff_scale, 1);
        assert_eq!((ow, oh), (4096, 4096));
        assert_eq!(rgba.len(), 4096 * 4096 * 4);

        let oversized_buf = PixelBuffer::new(4097, 4096);
        assert!(render_region_rgba(
            &oversized_buf,
            Rect2i::new(0, 0, 4097, 4096),
            1,
            false,
            false,
            TileSize::new(16, 16),
        )
        .is_err());

        // 2. canvas_read_pixels sparse cap: > 65_536 opaque pixels returns error.
        let mut sparse_store = make_store(260, 260, 16, 16);
        sparse_store
            .current_mut()
            .layers
            .active_layer_mut()
            .buffer
            .fill(Color::rgb(255, 0, 0));
        let (ok_res, _) = handle(
            &mut sparse_store,
            "canvas_read_pixels",
            &json!({
                "rect": { "x": 0, "y": 0, "width": 256, "height": 256 },
                "non_transparent_only": true
            }),
        )
        .unwrap();
        assert!(!ok_res.is_error);
        let (err_res, _) = handle(
            &mut sparse_store,
            "canvas_read_pixels",
            &json!({
                "rect": { "x": 0, "y": 0, "width": 257, "height": 256 },
                "non_transparent_only": true
            }),
        )
        .unwrap();
        assert!(err_res.is_error);

        // 3. canvas_silhouette_profile area cap: > 1_048_576 px returns error.
        let mut sil_store = make_store(1025, 1024, 16, 16);
        let (sil_err, _) = handle(
            &mut sil_store,
            "canvas_silhouette_profile",
            &json!({ "rect": { "x": 0, "y": 0, "width": 1025, "height": 1024 } }),
        )
        .unwrap();
        assert!(sil_err.is_error);
    }
}
