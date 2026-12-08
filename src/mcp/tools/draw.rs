//! Drawing & pixel manipulation MCP tools (`draw_*`).
//!
//! Every tool records a clean `ReverseDeltaCommand` onto `project.undo` so the
//! user can Ctrl+Z any AI drawing operation in a single step.

use serde_json::{json, Value};

use crate::core::brush::{blend_over_pixel, draw_to, erase_to, BrushShape, BrushSpec};
use crate::core::color::Color;
use crate::core::fill::{fill_command, fill_replace_all};
use crate::core::math::Rect2i;
use crate::core::png_codec::decode_png;
use crate::core::text::{discover_fonts, load_font_bytes, render_text, TextAlign, TextRenderParams};
use crate::mcp::base64;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{edit_layer_region_undoable, parse_color, resolve_layer_id};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "draw_pixels",
            description: "Set one or more pixels in a single undoable batch. Pass `pixels` as an array of `[x, y, color]` where color is `#RRGGBB`, `#RRGGBBAA`, or `[r,g,b,a]`. Optional `blend` (default false = overwrite, true = alpha-over).",
            input_schema: json!({
                "type": "object",
                "required": ["pixels"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "blend": { "type": "boolean", "description": "Alpha-composite over existing pixels instead of replacing (default: false)." },
                    "pixels": {
                        "type": "array",
                        "items": { "type": "array", "minItems": 3, "maxItems": 3 },
                        "description": "Array of [x, y, color] tuples."
                    }
                }
            }),
        },
        ToolDef {
            name: "draw_blit",
            description: "Paste a rectangular image onto a layer at (x, y) in a single undoable operation. Provide either `png_base64` (base64-encoded PNG) OR `rows` (2D array of hex colors, use null or '' for transparent skip).",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "png_base64": { "type": "string", "description": "Base64-encoded PNG image bytes." },
                    "rows": {
                        "type": "array",
                        "items": { "type": "array" },
                        "description": "2D array of hex color strings (#RRGGBB / #RRGGBBAA); null or empty string leaves pixel untouched when blend=true."
                    },
                    "blend": { "type": "boolean", "description": "Alpha-over composite onto layer (default: true). Set false to overwrite including transparency." }
                }
            }),
        },
        ToolDef {
            name: "draw_line",
            description: "Draw a crisp pixel-art Bresenham line from (x0, y0) to (x1, y1) with optional brush size/shape.",
            input_schema: json!({
                "type": "object",
                "required": ["x0", "y0", "x1", "y1", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x0": { "type": "integer" },
                    "y0": { "type": "integer" },
                    "x1": { "type": "integer" },
                    "y1": { "type": "integer" },
                    "color": {},
                    "brush_size": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "brush_shape": { "type": "string", "enum": ["square", "round"] },
                    "erase": { "type": "boolean" }
                }
            }),
        },
        ToolDef {
            name: "draw_rect",
            description: "Draw a filled or outlined rectangle on a layer.",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y", "width", "height", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 },
                    "color": {},
                    "filled": { "type": "boolean", "description": "True for filled rect, false for 1px outline (default: true)." },
                    "thickness": { "type": "integer", "minimum": 1, "description": "Outline thickness when filled=false (default: 1)." }
                }
            }),
        },
        ToolDef {
            name: "draw_ellipse",
            description: "Draw a pixel-art filled or outlined ellipse inside the bounding box (x, y, width, height).",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y", "width", "height", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 },
                    "color": {},
                    "filled": { "type": "boolean", "description": "Default: true." }
                }
            }),
        },
        ToolDef {
            name: "draw_polygon",
            description: "Draw a filled or outlined polygon from an array of [x, y] vertices.",
            input_schema: json!({
                "type": "object",
                "required": ["points", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "points": { "type": "array", "items": { "type": "array", "minItems": 2, "maxItems": 2 }, "minItems": 3 },
                    "color": {},
                    "filled": { "type": "boolean", "description": "Default: true." }
                }
            }),
        },
        ToolDef {
            name: "draw_stroke",
            description: "Draw a continuous polyline stroke through an array of [x, y] points using Pyxross's native brush engine.",
            input_schema: json!({
                "type": "object",
                "required": ["points"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "points": { "type": "array", "items": { "type": "array", "minItems": 2, "maxItems": 2 }, "minItems": 1 },
                    "color": { "description": "Color to paint; defaults to active primary color." },
                    "brush_size": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "brush_shape": { "type": "string", "enum": ["square", "round"] },
                    "erase": { "type": "boolean", "description": "Use eraser instead of pen (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "draw_fill",
            description: "Flood-fill starting at (x, y) with `color` and optional tolerance (0..255). Set contiguous=false to replace all matching pixels across the layer.",
            input_schema: json!({
                "type": "object",
                "required": ["x", "y", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "color": {},
                    "tolerance": { "type": "integer", "minimum": 0, "maximum": 255, "description": "Default: 0." },
                    "contiguous": { "type": "boolean", "description": "Default: true." }
                }
            }),
        },
        ToolDef {
            name: "draw_text",
            description: "Render crisp non-antialiased pixel-art text onto a layer at (x, y) using Pyxross's text engine.",
            input_schema: json!({
                "type": "object",
                "required": ["text", "x", "y"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "text": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "color": { "description": "Defaults to active primary color." },
                    "font_name": { "type": "string", "description": "Optional font name; defaults to project text_font." },
                    "font_size": { "type": "integer", "minimum": 5, "maximum": 128, "description": "Defaults to project text_size." },
                    "align": { "type": "string", "enum": ["left", "center", "right"] }
                }
            }),
        },
        ToolDef {
            name: "draw_replace_color",
            description: "Replace all pixels matching `from_color` (within `tolerance`) with `to_color` on the target layer.",
            input_schema: json!({
                "type": "object",
                "required": ["from_color", "to_color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "from_color": {},
                    "to_color": {},
                    "tolerance": { "type": "integer", "minimum": 0, "maximum": 255 }
                }
            }),
        },
        ToolDef {
            name: "draw_ascii_grid",
            description: "Draw a 2D pixel sprite or tile in one undoable call using a palette legend (1-char keys -> hex color or null/''/'transparent') and an array of row strings. Eliminates per-pixel coordinate math errors. Supports origin (x, y) or region {col, row}.",
            input_schema: json!({
                "type": "object",
                "required": ["legend", "rows"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer", "description": "Origin X in pixels (default: 0). Ignored if region is provided." },
                    "y": { "type": "integer", "description": "Origin Y in pixels (default: 0). Ignored if region is provided." },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Optional region cell {col, row}; auto-computes origin (col * tile_w, row * tile_h)."
                    },
                    "legend": {
                        "type": "object",
                        "description": "Map of 1-character string keys to hex color ('#rrggbb' / '#rrggbbaa' / [r,g,b,a]) or null / '' / 'transparent'."
                    },
                    "rows": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "2D character grid, one string per pixel row."
                    },
                    "clear_transparent": {
                        "type": "boolean",
                        "description": "If true, transparent legend entries erase existing pixels to [0,0,0,0]; if false (default), they leave existing pixels untouched."
                    }
                }
            }),
        },
        ToolDef {
            name: "draw_clear_rect",
            description: "Clear a rectangular area, a region cell {col, row}, or the entire layer (if omitted) to fully transparent.",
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
                        "description": "Optional region cell {col, row} to clear."
                    },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 }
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
        "draw_pixels" => Some(handle_draw_pixels(store, args)),
        "draw_blit" => Some(handle_draw_blit(store, args)),
        "draw_line" => Some(handle_draw_line(store, args)),
        "draw_rect" => Some(handle_draw_rect(store, args)),
        "draw_ellipse" => Some(handle_draw_ellipse(store, args)),
        "draw_polygon" => Some(handle_draw_polygon(store, args)),
        "draw_stroke" => Some(handle_draw_stroke(store, args)),
        "draw_fill" => Some(handle_draw_fill(store, args)),
        "draw_text" => Some(handle_draw_text(store, args)),
        "draw_replace_color" => Some(handle_draw_replace_color(store, args)),
        "draw_ascii_grid" => Some(handle_draw_ascii_grid(store, args)),
        "draw_clear_rect" => Some(handle_draw_clear_rect(store, args)),
        _ => None,
    }
}

fn parse_brush(args: &Value) -> BrushSpec {
    let size = args
        .get("brush_size")
        .and_then(|v| v.as_u64())
        .unwrap_or(1)
        .clamp(1, 64) as u8;
    let shape = match args
        .get("brush_shape")
        .and_then(|v| v.as_str())
        .unwrap_or("square")
        .to_ascii_lowercase()
        .as_str()
    {
        "round" | "circle" => BrushShape::Round,
        _ => BrushShape::Square,
    };
    BrushSpec { size, shape }
}

fn handle_draw_pixels(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(items) = args.get("pixels").and_then(|v| v.as_array()) else {
        return (ToolCallResult::error("pixels array is required"), false);
    };
    if items.is_empty() {
        return (ToolCallResult::json(&json!({ "drawn": 0 })), false);
    }
    let blend = args.get("blend").and_then(|v| v.as_bool()).unwrap_or(false);

    let mut parsed = Vec::with_capacity(items.len());
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for (idx, item) in items.iter().enumerate() {
        let Some(tup) = item.as_array() else {
            return (
                ToolCallResult::error(format!("pixels[{idx}] must be [x, y, color]")),
                false,
            );
        };
        if tup.len() < 3 {
            return (
                ToolCallResult::error(format!("pixels[{idx}] must have 3 elements")),
                false,
            );
        }
        let Some(x) = tup[0].as_i64() else {
            return (ToolCallResult::error(format!("pixels[{idx}].x invalid")), false);
        };
        let Some(y) = tup[1].as_i64() else {
            return (ToolCallResult::error(format!("pixels[{idx}].y invalid")), false);
        };
        let color = match parse_color(&tup[2]) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(format!("pixels[{idx}]: {e}")), false),
        };
        let (x, y) = (x as i32, y as i32);
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
        parsed.push((x, y, color));
    }

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(min_x, min_y, max_x - min_x + 1, max_y - min_y + 1);
    let count = parsed.len();
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Draw Pixels", |buf| {
        let (w, h) = (buf.width() as i32, buf.height() as i32);
        for (x, y, color) in parsed {
            if x >= 0 && y >= 0 && x < w && y < h {
                if blend {
                    let dst = buf.get_pixel(x as usize, y as usize).unwrap_or_default();
                    buf.set_pixel(x as usize, y as usize, blend_over_pixel(dst, color));
                } else {
                    buf.set_pixel(x as usize, y as usize, color);
                }
            }
        }
    }) {
        Ok(changed) => (
            ToolCallResult::json(&json!({ "drawn": count, "changed": changed })),
            changed,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_blit(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(dst_x) = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32) else {
        return (ToolCallResult::error("x is required"), false);
    };
    let Some(dst_y) = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32) else {
        return (ToolCallResult::error("y is required"), false);
    };
    let blend = args.get("blend").and_then(|v| v.as_bool()).unwrap_or(true);

    let (src_w, src_h, rgba): (usize, usize, Vec<u8>) =
        if let Some(b64) = args.get("png_base64").and_then(|v| v.as_str()) {
            let png_bytes = match base64::decode(b64) {
                Ok(b) => b,
                Err(e) => return (ToolCallResult::error(format!("invalid base64: {e}")), false),
            };
            match decode_png(&png_bytes) {
                Ok(img) => (img.width, img.height, img.rgba),
                Err(e) => return (ToolCallResult::error(format!("invalid PNG: {e}")), false),
            }
        } else if let Some(rows) = args.get("rows").and_then(|v| v.as_array()) {
            if rows.is_empty() {
                return (ToolCallResult::error("rows must not be empty"), false);
            }
            let h = rows.len();
            let w = rows[0].as_array().map(|r| r.len()).unwrap_or(0);
            if w == 0 {
                return (ToolCallResult::error("rows[0] must not be empty"), false);
            }
            let mut bytes = vec![0u8; w * h * 4];
            for (ry, row_val) in rows.iter().enumerate() {
                let Some(row) = row_val.as_array() else {
                    return (
                        ToolCallResult::error(format!("rows[{ry}] must be an array")),
                        false,
                    );
                };
                for (rx, cell) in row.iter().take(w).enumerate() {
                    if cell.is_null() || cell.as_str() == Some("") || cell.as_str() == Some(".") {
                        continue;
                    }
                    let c = match parse_color(cell) {
                        Ok(c) => c,
                        Err(e) => {
                            return (
                                ToolCallResult::error(format!("rows[{ry}][{rx}]: {e}")),
                                false,
                            )
                        }
                    };
                    let idx = (ry * w + rx) * 4;
                    bytes[idx] = c.r;
                    bytes[idx + 1] = c.g;
                    bytes[idx + 2] = c.b;
                    bytes[idx + 3] = c.a;
                }
            }
            (w, h, bytes)
        } else {
            return (
                ToolCallResult::error("provide either 'png_base64' or 'rows'"),
                false,
            );
        };

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(dst_x, dst_y, src_w as i32, src_h as i32);
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Blit", |buf| {
        let (cw, ch) = (buf.width() as i32, buf.height() as i32);
        for sy in 0..src_h {
            let ty = dst_y + sy as i32;
            if ty < 0 || ty >= ch {
                continue;
            }
            for sx in 0..src_w {
                let tx = dst_x + sx as i32;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let idx = (sy * src_w + sx) * 4;
                let src = Color::rgba(rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]);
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
    }) {
        Ok(changed) => (
            ToolCallResult::json(&json!({
                "blitted": true,
                "x": dst_x,
                "y": dst_y,
                "width": src_w,
                "height": src_h,
                "changed": changed
            })),
            changed,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn bresenham_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let mut pts = Vec::new();
    let mut x = x0;
    let mut y = y0;
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        pts.push((x, y));
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
    pts
}

fn handle_draw_line(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
        args.get("x0").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y0").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("x1").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y1").and_then(|v| v.as_i64()).map(|v| v as i32),
    ) else {
        return (ToolCallResult::error("x0, y0, x1, y1 are required"), false);
    };
    let erase = args.get("erase").and_then(|v| v.as_bool()).unwrap_or(false);
    let color = if erase {
        Color::TRANSPARENT
    } else {
        match args.get("color").ok_or("color is required").and_then(|v| parse_color(v).map_err(|_| "invalid color")) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        }
    };
    let brush = parse_brush(args);
    let pad = brush.size as i32;
    let region = Rect2i::new(
        x0.min(x1) - pad,
        y0.min(y1) - pad,
        (x1 - x0).abs() + pad * 2 + 1,
        (y1 - y0).abs() + pad * 2 + 1,
    );
    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let pts = bresenham_points(x0, y0, x1, y1);
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Line", |buf| {
        for (px, py) in pts {
            if erase {
                erase_to(buf, brush, px, py);
            } else {
                draw_to(buf, brush, px, py, color);
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_rect(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x), Some(y), Some(w), Some(h)) = (
        args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("width").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("height").and_then(|v| v.as_i64()).map(|v| v as i32),
    ) else {
        return (ToolCallResult::error("x, y, width, height are required"), false);
    };
    if w <= 0 || h <= 0 {
        return (ToolCallResult::error("width and height must be positive"), false);
    }
    let color = match args.get("color").ok_or("color required").and_then(|v| parse_color(v).map_err(|_| "invalid color")) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let filled = args.get("filled").and_then(|v| v.as_bool()).unwrap_or(true);
    let thickness = args
        .get("thickness")
        .and_then(|v| v.as_i64())
        .unwrap_or(1)
        .max(1) as i32;

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(x, y, w, h);
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Rect", |buf| {
        let (cw, ch) = (buf.width() as i32, buf.height() as i32);
        for py in y..(y + h) {
            if py < 0 || py >= ch {
                continue;
            }
            for px in x..(x + w) {
                if px < 0 || px >= cw {
                    continue;
                }
                let on_edge = px < x + thickness
                    || px >= x + w - thickness
                    || py < y + thickness
                    || py >= y + h - thickness;
                if filled || on_edge {
                    buf.set_pixel(px as usize, py as usize, color);
                }
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_ellipse(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x), Some(y), Some(w), Some(h)) = (
        args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("width").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("height").and_then(|v| v.as_i64()).map(|v| v as i32),
    ) else {
        return (ToolCallResult::error("x, y, width, height are required"), false);
    };
    if w <= 0 || h <= 0 {
        return (ToolCallResult::error("width and height must be positive"), false);
    }
    let color = match args.get("color").ok_or("color required").and_then(|v| parse_color(v).map_err(|_| "invalid color")) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let filled = args.get("filled").and_then(|v| v.as_bool()).unwrap_or(true);

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(x, y, w, h);
    let cx = x as f64 + (w as f64 - 1.0) * 0.5;
    let cy = y as f64 + (h as f64 - 1.0) * 0.5;
    let rx = (w as f64 * 0.5).max(0.5);
    let ry = (h as f64 * 0.5).max(0.5);

    match edit_layer_region_undoable(proj, layer_id, region, "MCP Ellipse", |buf| {
        let (cw, ch) = (buf.width() as i32, buf.height() as i32);
        let inside = |px: i32, py: i32| -> bool {
            let dx = (px as f64 - cx) / rx;
            let dy = (py as f64 - cy) / ry;
            dx * dx + dy * dy <= 1.0
        };
        for py in y..(y + h) {
            if py < 0 || py >= ch {
                continue;
            }
            for px in x..(x + w) {
                if px < 0 || px >= cw {
                    continue;
                }
                if !inside(px, py) {
                    continue;
                }
                if filled {
                    buf.set_pixel(px as usize, py as usize, color);
                } else {
                    let is_border = !inside(px - 1, py)
                        || !inside(px + 1, py)
                        || !inside(px, py - 1)
                        || !inside(px, py + 1);
                    if is_border {
                        buf.set_pixel(px as usize, py as usize, color);
                    }
                }
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_polygon(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(pts_val) = args.get("points").and_then(|v| v.as_array()) else {
        return (ToolCallResult::error("points array is required"), false);
    };
    if pts_val.len() < 3 {
        return (ToolCallResult::error("polygon requires at least 3 points"), false);
    }
    let color = match args.get("color").ok_or("color required").and_then(|v| parse_color(v).map_err(|_| "invalid color")) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let filled = args.get("filled").and_then(|v| v.as_bool()).unwrap_or(true);

    let mut pts = Vec::with_capacity(pts_val.len());
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for p in pts_val {
        let Some(arr) = p.as_array() else {
            return (ToolCallResult::error("each point must be [x, y]"), false);
        };
        let (Some(px), Some(py)) = (
            arr.first().and_then(|v| v.as_i64()).map(|v| v as i32),
            arr.get(1).and_then(|v| v.as_i64()).map(|v| v as i32),
        ) else {
            return (ToolCallResult::error("invalid point coordinates"), false);
        };
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
        pts.push((px, py));
    }

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(min_x, min_y, max_x - min_x + 1, max_y - min_y + 1);
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Polygon", |buf| {
        let (cw, ch) = (buf.width() as i32, buf.height() as i32);
        if filled {
            for py in min_y..=max_y {
                if py < 0 || py >= ch {
                    continue;
                }
                for px in min_x..=max_x {
                    if px < 0 || px >= cw {
                        continue;
                    }
                    if crate::core::selection_ops::point_in_polygon(
                        &pts,
                        px as f64 + 0.5,
                        py as f64 + 0.5,
                    ) {
                        buf.set_pixel(px as usize, py as usize, color);
                    }
                }
            }
        }
        for i in 0..pts.len() {
            let (x0, y0) = pts[i];
            let (x1, y1) = pts[(i + 1) % pts.len()];
            for (px, py) in bresenham_points(x0, y0, x1, y1) {
                if px >= 0 && py >= 0 && px < cw && py < ch {
                    buf.set_pixel(px as usize, py as usize, color);
                }
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_stroke(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(pts_val) = args.get("points").and_then(|v| v.as_array()) else {
        return (ToolCallResult::error("points array is required"), false);
    };
    if pts_val.is_empty() {
        return (ToolCallResult::error("points must not be empty"), false);
    }
    let erase = args.get("erase").and_then(|v| v.as_bool()).unwrap_or(false);
    let brush = parse_brush(args);

    let mut pts = Vec::with_capacity(pts_val.len());
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for p in pts_val {
        let Some(arr) = p.as_array() else {
            return (ToolCallResult::error("each point must be [x, y]"), false);
        };
        let (Some(px), Some(py)) = (
            arr.first().and_then(|v| v.as_i64()).map(|v| v as i32),
            arr.get(1).and_then(|v| v.as_i64()).map(|v| v as i32),
        ) else {
            return (ToolCallResult::error("invalid point coordinates"), false);
        };
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
        pts.push((px, py));
    }

    let proj = store.current_mut();
    let color = if erase {
        Color::TRANSPARENT
    } else if let Some(cval) = args.get("color") {
        match parse_color(cval) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else {
        proj.color
    };

    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let pad = brush.size as i32;
    let region = Rect2i::new(
        min_x - pad,
        min_y - pad,
        (max_x - min_x) + pad * 2 + 1,
        (max_y - min_y) + pad * 2 + 1,
    );
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Stroke", |buf| {
        if pts.len() == 1 {
            let (px, py) = pts[0];
            if erase {
                erase_to(buf, brush, px, py);
            } else {
                draw_to(buf, brush, px, py, color);
            }
        } else {
            for win in pts.windows(2) {
                for (px, py) in bresenham_points(win[0].0, win[0].1, win[1].0, win[1].1) {
                    if erase {
                        erase_to(buf, brush, px, py);
                    } else {
                        draw_to(buf, brush, px, py, color);
                    }
                }
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_fill(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x), Some(y)) = (
        args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
    ) else {
        return (ToolCallResult::error("x and y are required"), false);
    };
    let color = match args.get("color").ok_or("color required").and_then(|v| parse_color(v).map_err(|_| "invalid color")) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let tolerance = args
        .get("tolerance")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(255) as u8;
    let contiguous = args
        .get("contiguous")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    {
        let Some(layer) = proj.layers.layer(layer_id) else {
            return (ToolCallResult::error("layer not found"), false);
        };
        if layer.is_group {
            return (ToolCallResult::error("cannot fill a group layer"), false);
        }
        if layer.locked {
            return (ToolCallResult::error("layer is locked"), false);
        }
    }

    if contiguous {
        let cmd_opt = {
            let layer = proj.layers.layer_mut(layer_id).unwrap();
            fill_command(layer_id, &mut layer.buffer, x, y, color, tolerance, false)
        };
        if let Some(cmd) = cmd_opt {
            proj.undo.push(Box::new(cmd));
            proj.mark_dirty();
            (ToolCallResult::json(&json!({ "filled": true })), true)
        } else {
            (ToolCallResult::json(&json!({ "filled": false })), false)
        }
    } else {
        let (cw, ch) = proj.layers.canvas_size();
        let full = Rect2i::new(0, 0, cw as i32, ch as i32);
        match edit_layer_region_undoable(proj, layer_id, full, "MCP Fill Global", |buf| {
            let _ = fill_replace_all(buf, x, y, color, tolerance);
        }) {
            Ok(changed) => (ToolCallResult::json(&json!({ "filled": changed })), changed),
            Err(e) => (ToolCallResult::error(e), false),
        }
    }
}

fn handle_draw_text(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return (ToolCallResult::error("text is required"), false);
    };
    let (Some(x), Some(y)) = (
        args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
        args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
    ) else {
        return (ToolCallResult::error("x and y are required"), false);
    };
    let proj = store.current_mut();
    let color = if let Some(cval) = args.get("color") {
        match parse_color(cval) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else {
        proj.color
    };
    let font_name = args
        .get("font_name")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| proj.text_font.clone());
    let font_size = args
        .get("font_size")
        .and_then(|v| v.as_u64())
        .map(|v| v.clamp(5, 128) as u32)
        .unwrap_or(proj.text_size);
    let align = match args
        .get("align")
        .and_then(|v| v.as_str())
        .unwrap_or("left")
        .to_ascii_lowercase()
        .as_str()
    {
        "center" => TextAlign::Center,
        "right" => TextAlign::Right,
        _ => TextAlign::Left,
    };

    let fonts = discover_fonts();
    let font_bytes = load_font_bytes(&font_name, &fonts);
    let params = TextRenderParams {
        text: text.to_owned(),
        font_name,
        font_size,
        color: [color.r, color.g, color.b, color.a],
        align,
    };
    let layout = render_text(&params, font_bytes.as_deref());
    if layout.width == 0 || layout.height == 0 {
        return (
            ToolCallResult::json(&json!({ "rendered": false, "width": 0, "height": 0 })),
            false,
        );
    }

    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(x, y, layout.width as i32, layout.height as i32);
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Text", |buf| {
        let (cw, ch) = (buf.width() as i32, buf.height() as i32);
        let (lw, lh) = (layout.width as usize, layout.height as usize);
        for sy in 0..lh {
            let ty = y + sy as i32;
            if ty < 0 || ty >= ch {
                continue;
            }
            for sx in 0..lw {
                let tx = x + sx as i32;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let idx = (sy * lw + sx) * 4;
                let src = Color::rgba(
                    layout.rgba[idx],
                    layout.rgba[idx + 1],
                    layout.rgba[idx + 2],
                    layout.rgba[idx + 3],
                );
                if src.a > 0 {
                    let dst = buf.get_pixel(tx as usize, ty as usize).unwrap_or_default();
                    buf.set_pixel(tx as usize, ty as usize, blend_over_pixel(dst, src));
                }
            }
        }
    }) {
        Ok(changed) => (
            ToolCallResult::json(&json!({
                "rendered": true,
                "width": layout.width,
                "height": layout.height,
                "changed": changed
            })),
            changed,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_replace_color(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let from_c = match args
        .get("from_color")
        .ok_or("from_color required")
        .and_then(|v| parse_color(v).map_err(|_| "invalid from_color"))
    {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let to_c = match args
        .get("to_color")
        .ok_or("to_color required")
        .and_then(|v| parse_color(v).map_err(|_| "invalid to_color"))
    {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let tol = args
        .get("tolerance")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(255) as u8;

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let (cw, ch) = proj.layers.canvas_size();
    let full = Rect2i::new(0, 0, cw as i32, ch as i32);
    let mut replaced = 0usize;
    match edit_layer_region_undoable(proj, layer_id, full, "MCP Replace Color", |buf| {
        for py in 0..buf.height() {
            for px in 0..buf.width() {
                if let Some(c) = buf.get_pixel(px, py) {
                    if crate::core::selection_ops::within_tolerance(c, from_c, tol) {
                        buf.set_pixel(px, py, to_c);
                        replaced += 1;
                    }
                }
            }
        }
    }) {
        Ok(changed) => (
            ToolCallResult::json(&json!({ "replaced": replaced, "changed": changed })),
            changed,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_ascii_grid(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(legend_obj) = args.get("legend").and_then(|v| v.as_object()) else {
        return (ToolCallResult::error("legend object is required"), false);
    };
    let Some(rows_arr) = args.get("rows").and_then(|v| v.as_array()) else {
        return (ToolCallResult::error("rows array is required"), false);
    };
    if rows_arr.is_empty() {
        return (
            ToolCallResult::json(&json!({
                "pixels_written": 0,
                "width": 0,
                "height": 0,
                "origin": { "x": 0, "y": 0 },
                "changed": false
            })),
            false,
        );
    }

    let mut legend: std::collections::HashMap<char, Option<Color>> =
        std::collections::HashMap::with_capacity(legend_obj.len());
    for (k, v) in legend_obj {
        let mut chars = k.chars();
        let Some(ch) = chars.next() else {
            return (
                ToolCallResult::error("legend keys must be 1-character strings (got empty key)"),
                false,
            );
        };
        if chars.next().is_some() {
            return (
                ToolCallResult::error(format!(
                    "legend key '{k}' must be exactly 1 character"
                )),
                false,
            );
        }
        let is_transparent = v.is_null()
            || v.as_str()
                .map(|s| {
                    let t = s.trim();
                    t.is_empty() || t.eq_ignore_ascii_case("transparent")
                })
                .unwrap_or(false);
        if is_transparent {
            legend.insert(ch, None);
        } else {
            match parse_color(v) {
                Ok(c) => {
                    legend.insert(ch, Some(c));
                }
                Err(e) => {
                    return (
                        ToolCallResult::error(format!("legend['{k}']: {e}")),
                        false,
                    );
                }
            }
        }
    }

    let mut grid_rows: Vec<Vec<Option<Color>>> = Vec::with_capacity(rows_arr.len());
    let mut max_w = 0usize;
    for (ry, row_val) in rows_arr.iter().enumerate() {
        let Some(row_str) = row_val.as_str() else {
            return (
                ToolCallResult::error(format!("rows[{ry}] must be a string")),
                false,
            );
        };
        let mut parsed_row = Vec::with_capacity(row_str.chars().count());
        for (rx, ch) in row_str.chars().enumerate() {
            let Some(&entry) = legend.get(&ch) else {
                return (
                    ToolCallResult::error(format!(
                        "unknown character '{ch}' at row {ry}, col {rx}; add '{ch}' to legend"
                    )),
                    false,
                );
            };
            parsed_row.push(entry);
        }
        max_w = max_w.max(parsed_row.len());
        grid_rows.push(parsed_row);
    }

    let height = grid_rows.len();
    let clear_transparent = args
        .get("clear_transparent")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let (origin_x, origin_y) = if let Some(reg) = args.get("region").filter(|v| !v.is_null()) {
        let Some(col) = reg.get("col").and_then(|v| v.as_u64()) else {
            return (ToolCallResult::error("region.col required"), false);
        };
        let Some(row) = reg.get("row").and_then(|v| v.as_u64()) else {
            return (ToolCallResult::error("region.row required"), false);
        };
        let tw = proj.tile_size.w.max(1) as i32;
        let th = proj.tile_size.h.max(1) as i32;
        ((col as i32).saturating_mul(tw), (row as i32).saturating_mul(th))
    } else {
        (
            args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
            args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        )
    };

    if max_w == 0 {
        return (
            ToolCallResult::json(&json!({
                "pixels_written": 0,
                "width": 0,
                "height": height,
                "origin": { "x": origin_x, "y": origin_y },
                "changed": false
            })),
            false,
        );
    }

    let bbox = Rect2i::new(origin_x, origin_y, max_w as i32, height as i32);
    let mut pixels_written = 0usize;
    match edit_layer_region_undoable(proj, layer_id, bbox, "MCP Draw ASCII Grid", |buf| {
        let (bw, bh) = (buf.width() as i32, buf.height() as i32);
        for (ry, row) in grid_rows.iter().enumerate() {
            let py = origin_y + ry as i32;
            if py < 0 || py >= bh {
                continue;
            }
            for (rx, entry) in row.iter().enumerate() {
                let px = origin_x + rx as i32;
                if px < 0 || px >= bw {
                    continue;
                }
                match entry {
                    Some(color) => {
                        buf.set_pixel(px as usize, py as usize, *color);
                        pixels_written += 1;
                    }
                    None if clear_transparent => {
                        buf.set_pixel(px as usize, py as usize, Color::TRANSPARENT);
                        pixels_written += 1;
                    }
                    None => {}
                }
            }
        }
    }) {
        Ok(changed) => (
            ToolCallResult::json(&json!({
                "pixels_written": pixels_written,
                "width": max_w,
                "height": height,
                "origin": { "x": origin_x, "y": origin_y },
                "changed": changed
            })),
            changed,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_clear_rect(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let (cw, ch) = proj.layers.canvas_size();
    let region = if let Some(reg) = args.get("region").filter(|v| !v.is_null()) {
        let Some(col) = reg.get("col").and_then(|v| v.as_u64()) else {
            return (ToolCallResult::error("region.col required"), false);
        };
        let Some(row) = reg.get("row").and_then(|v| v.as_u64()) else {
            return (ToolCallResult::error("region.row required"), false);
        };
        let tw = proj.tile_size.w.max(1) as i32;
        let th = proj.tile_size.h.max(1) as i32;
        Rect2i::new((col as i32).saturating_mul(tw), (row as i32).saturating_mul(th), tw, th)
    } else if args.get("width").is_some() && args.get("height").is_some() {
        let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let w = args.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let h = args.get("height").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        if w <= 0 || h <= 0 {
            return (ToolCallResult::error("width and height must be positive"), false);
        }
        Rect2i::new(x, y, w, h)
    } else {
        Rect2i::new(0, 0, cw as i32, ch as i32)
    };
    match edit_layer_region_undoable(proj, layer_id, region, "MCP Clear", |buf| {
        let (bw, bh) = (buf.width() as i32, buf.height() as i32);
        for py in region.y..(region.y + region.h) {
            if py < 0 || py >= bh {
                continue;
            }
            for px in region.x..(region.x + region.w) {
                if px < 0 || px >= bw {
                    continue;
                }
                buf.set_pixel(px as usize, py as usize, Color::TRANSPARENT);
            }
        }
    }) {
        Ok(changed) => (ToolCallResult::json(&json!({ "changed": changed })), changed),
        Err(e) => (ToolCallResult::error(e), false),
    }
}
