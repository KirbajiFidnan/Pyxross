//! Drawing & pixel manipulation MCP tools (`draw_*`).
//!
//! Every tool records a clean `ReverseDeltaCommand` onto `project.undo` so the
//! user can Ctrl+Z any AI drawing operation in a single step.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::core::assist::color_ramp::nearest_palette_color;
use crate::core::assist::constraints::EditConstraints;
use crate::core::assist::workflow::parse_ascii_grid;
use crate::core::brush::{blend_over_pixel, draw_to, erase_to, BrushShape, BrushSpec};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::fill::{fill_command, fill_replace_all};
use crate::core::math::Rect2i;
use crate::core::model::LayerId;
use crate::core::png_codec::{decode_png, encode_png};
use crate::core::text::{discover_fonts, load_font_bytes, render_text, TextAlign, TextRenderParams};
use crate::mcp::base64;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::assist;
use crate::mcp::tools::{edit_layer_region_undoable, parse_color, resolve_layer_id};
use crate::ui::project::{ProjectSession, ProjectStore};

const MAX_RENDER_OUTPUT_PIXELS: usize = 16_777_216;
const MAX_BLIT_DIM: usize = 4096;
const MAX_BLIT_PIXELS: usize = 4096 * 4096;
const MAX_LINE_POINTS: usize = 32_768;
const LINE_CLIP_BOUND: i64 = 8_192;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_TEXT_LINES: usize = 128;

fn with_constraint_schema(mut schema: Value) -> Value {
    if let Some(props) = schema.get_mut("properties").and_then(|v| v.as_object_mut()) {
        props.insert(
            "alpha_lock".to_owned(),
            json!({ "type": "boolean", "description": "Only modify existing opaque (alpha > 0) pixels." }),
        );
        props.insert(
            "palette_lock".to_owned(),
            json!({ "description": "Snap non-transparent colors to nearest OKLab palette entry (true = active palette, or array of hex colors)." }),
        );
        props.insert(
            "clip_layer_name".to_owned(),
            json!({ "type": "string", "description": "Restrict writes to the opaque silhouette of the named layer (expanded by max_expand_px)." }),
        );
        props.insert(
            "max_expand_px".to_owned(),
            json!({ "type": "integer", "minimum": 0, "description": "Chebyshev dilation radius around clip_layer_name silhouette (default: 0)." }),
        );
        props.insert(
            "forbid_layer_name".to_owned(),
            json!({ "type": "string", "description": "Forbid writes over opaque pixels of the named layer." }),
        );
        props.insert(
            "constraints".to_owned(),
            json!({ "type": "object", "description": "Optional nested constraints object (alpha_lock, palette_lock, clip_layer_name, max_expand_px, forbid_layer_name, reject_on_clip)." }),
        );
        props.insert(
            "reject_on_clip".to_owned(),
            json!({ "type": "boolean", "description": "If true and any attempted pixel write is blocked by constraints, abort without modifying the canvas and return an error." }),
        );
        props.insert(
            "dry_run".to_owned(),
            json!({ "type": "boolean", "description": "Simulate the edit on a cloned buffer without modifying the project or undo stack." }),
        );
        props.insert(
            "preview_scale".to_owned(),
            json!({ "type": "integer", "minimum": 1, "maximum": 32, "description": "Optional nearest-neighbor PNG preview scale when dry_run=true." }),
        );
    }
    schema
}

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "draw_pixels",
            description: "Set one or more pixels in a single undoable batch. Pass `pixels` as an array of `[x, y, color]` where color is `#RRGGBB`, `#RRGGBBAA`, or `[r,g,b,a]`. Optional `blend` (default false = overwrite, true = alpha-over). Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_blit",
            description: "Paste a rectangular image onto a layer at (x, y) in a single undoable operation. Provide either `png_base64` (base64-encoded PNG) OR `rows` (2D array of hex colors, use null or '' for transparent skip). Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_line",
            description: "Draw a crisp pixel-art Bresenham line from (x0, y0) to (x1, y1) with optional brush size/shape. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_rect",
            description: "Draw a filled or outlined rectangle on a layer. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_ellipse",
            description: "Draw a pixel-art filled or outlined ellipse inside the bounding box (x, y, width, height). Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_polygon",
            description: "Draw a filled or outlined polygon from an array of [x, y] vertices. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
                "type": "object",
                "required": ["points", "color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "points": { "type": "array", "items": { "type": "array", "minItems": 2, "maxItems": 2 }, "minItems": 3 },
                    "color": {},
                    "filled": { "type": "boolean", "description": "Default: true." }
                }
            })),
        },
        ToolDef {
            name: "draw_stroke",
            description: "Draw a continuous polyline stroke through an array of [x, y] points using Pyxross's native brush engine. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_fill",
            description: "Flood-fill starting at (x, y) with `color` and optional tolerance (0..255). Set contiguous=false to replace all matching pixels across the layer. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_text",
            description: "Render crisp non-antialiased pixel-art text onto a layer at (x, y) using Pyxross's text engine. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
        },
        ToolDef {
            name: "draw_replace_color",
            description: "Replace all pixels matching `from_color` (within `tolerance`) with `to_color` on the target layer. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
                "type": "object",
                "required": ["from_color", "to_color"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "from_color": {},
                    "to_color": {},
                    "tolerance": { "type": "integer", "minimum": 0, "maximum": 255 }
                }
            })),
        },
        ToolDef {
            name: "draw_ascii_grid",
            description: "Draw or patch a 2D pixel sprite or tile in one undoable call. Supports legacy `rows` (compact or spaced), multi-line `grid` (spaced/compact with optional column/row rulers), or `patch_rows` ([{y, row}, ...]) using either `legend` or `use_project_symbols: true`. Supports strict_size, EditConstraints, reject_on_clip, and dry_run.",
            input_schema: with_constraint_schema(json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "x": { "type": "integer", "description": "Origin X in pixels (default: 0). Ignored if region or rect is provided." },
                    "y": { "type": "integer", "description": "Origin Y in pixels (default: 0). Ignored if region or rect is provided." },
                    "region": {
                        "type": "object",
                        "properties": {
                            "col": { "type": "integer", "minimum": 0 },
                            "row": { "type": "integer", "minimum": 0 }
                        },
                        "description": "Optional region cell {col, row}; auto-computes origin (col * tile_w, row * tile_h)."
                    },
                    "rect": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer", "minimum": 1 },
                            "height": { "type": "integer", "minimum": 1 }
                        },
                        "description": "Optional target rectangle {x, y, width, height}."
                    },
                    "legend": {
                        "type": "object",
                        "description": "Map of 1-character string keys to hex color ('#rrggbb' / '#rrggbbaa' / [r,g,b,a]) or null / '' / 'transparent'."
                    },
                    "use_project_symbols": {
                        "type": "boolean",
                        "description": "If true, resolve symbols from project palette_symbols (can be combined with legend overrides)."
                    },
                    "rows": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "2D character grid, one string per pixel row (compact or spaced)."
                    },
                    "grid": {
                        "type": "string",
                        "description": "Multi-line ASCII pixel grid (compact or spaced, with optional column/row rulers)."
                    },
                    "patch_rows": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["y", "row"],
                            "properties": {
                                "y": { "type": "integer" },
                                "row": { "type": "string" }
                            }
                        },
                        "description": "Patch specific rows [{y, row}, ...] where y is local row inside region/rect or canvas row."
                    },
                    "strict_size": {
                        "type": "boolean",
                        "description": "If true with region/rect, reject grids whose dimensions do not exactly match the target size (default: false)."
                    },
                    "clear_transparent": {
                        "type": "boolean",
                        "description": "If true, transparent legend entries erase existing pixels to [0,0,0,0]; if false (default), they leave existing pixels untouched."
                    }
                }
            })),
        },
        ToolDef {
            name: "draw_clear_rect",
            description: "Clear a rectangular area, a region cell {col, row}, or the entire layer (if omitted) to fully transparent. Supports EditConstraints and dry_run.",
            input_schema: with_constraint_schema(json!({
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
            })),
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

const MAX_REJECTED_COORDS: usize = 32;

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

struct ConstrainedStats {
    pixels_written: usize,
    clipped_pixels: usize,
    rejected_coords: Vec<[i32; 2]>,
}

impl ConstrainedStats {
    fn new() -> Self {
        Self {
            pixels_written: 0,
            clipped_pixels: 0,
            rejected_coords: Vec::new(),
        }
    }

    fn record_rejected(&mut self, x: i32, y: i32) {
        self.clipped_pixels += 1;
        if self.rejected_coords.len() < MAX_REJECTED_COORDS
            && !self.rejected_coords.contains(&[x, y])
        {
            self.rejected_coords.push([x, y]);
        }
    }
}

struct PixelWriter<'a> {
    buf: &'a mut PixelBuffer,
    constraints: Option<&'a EditConstraints>,
    edit_rect: Rect2i,
    track_stats: bool,
    stats: ConstrainedStats,
}

impl<'a> PixelWriter<'a> {
    fn new(
        buf: &'a mut PixelBuffer,
        constraints: Option<&'a EditConstraints>,
        edit_rect: Rect2i,
        track_stats: bool,
    ) -> Self {
        Self {
            buf,
            constraints,
            edit_rect,
            track_stats,
            stats: ConstrainedStats::new(),
        }
    }

    fn allows(&self, x: i32, y: i32) -> bool {
        let (cw, ch) = (self.buf.width() as i32, self.buf.height() as i32);
        if x < 0 || y < 0 || x >= cw || y >= ch || !self.edit_rect.contains(x, y) {
            return false;
        }
        let Some(c) = self.constraints else {
            return true;
        };
        if c.alpha_lock
            && self
                .buf
                .get_pixel(x as usize, y as usize)
                .is_none_or(|p| p.a == 0)
        {
            return false;
        }
        if let Some(mask) = &c.clip_mask {
            if !mask.allows(x, y) {
                return false;
            }
        }
        true
    }

    fn resolve_color(&self, color: Color) -> Color {
        if let Some(c) = self.constraints {
            if let Some(pal) = &c.palette_lock {
                if color.a > 0 && !pal.is_empty() {
                    return nearest_palette_color(color, pal);
                }
            }
        }
        color
    }

    fn write(&mut self, x: i32, y: i32, color: Color, blend: bool) -> bool {
        let (cw, ch) = (self.buf.width() as i32, self.buf.height() as i32);
        if x < 0 || y < 0 || x >= cw || y >= ch {
            return false;
        }
        let target_color = if blend {
            let dst = self.buf.get_pixel(x as usize, y as usize).unwrap_or_default();
            blend_over_pixel(dst, color)
        } else {
            color
        };
        if let Some(c) = self.constraints {
            if c.apply_pixel(self.buf, x, y, target_color, self.edit_rect) {
                self.stats.pixels_written += 1;
                true
            } else {
                self.stats.record_rejected(x, y);
                false
            }
        } else {
            self.buf.set_pixel(x as usize, y as usize, target_color);
            self.stats.pixels_written += 1;
            true
        }
    }

    fn stamp_brush(
        &mut self,
        brush: BrushSpec,
        offsets: &[(i32, i32)],
        cx: i32,
        cy: i32,
        color: Color,
        erase: bool,
    ) {
        if self.constraints.is_none() && !self.track_stats {
            if erase {
                erase_to(self.buf, brush, cx, cy);
            } else {
                draw_to(self.buf, brush, cx, cy, color);
            }
            return;
        }
        for &(dx, dy) in offsets {
            let tx = cx + dx;
            let ty = cy + dy;
            if erase {
                self.write(tx, ty, Color::TRANSPARENT, false);
            } else {
                self.write(tx, ty, color, true);
            }
        }
    }
}

struct DrawExecOutcome {
    changed: bool,
    dry_run: bool,
    constrained: bool,
    pixels_written: usize,
    clipped_pixels: usize,
    rejected_coords: Vec<[i32; 2]>,
    preview_png: Option<Vec<u8>>,
}

fn buffer_region_changed(orig: &PixelBuffer, edited: &PixelBuffer, rect: Rect2i) -> bool {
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

fn render_preview_png(buf: &PixelBuffer, rect: Rect2i, scale: usize) -> Option<Vec<u8>> {
    if rect.is_empty() || scale == 0 {
        return None;
    }
    let rw = rect.w as usize;
    let rh = rect.h as usize;
    let effective_scale = clamp_render_scale(rw, rh, scale)?;
    let out_w = rw.checked_mul(effective_scale)?;
    let out_h = rh.checked_mul(effective_scale)?;
    let pixels = out_w.checked_mul(out_h)?;
    if pixels > MAX_RENDER_OUTPUT_PIXELS {
        return None;
    }
    let mut rgba = vec![0u8; pixels.checked_mul(4)?];
    for sy in 0..rh {
        let cy = (rect.y + sy as i32) as usize;
        for sx in 0..rw {
            let cx = (rect.x + sx as i32) as usize;
            let c = buf.get_pixel(cx, cy).unwrap_or_default();
            for dy in 0..effective_scale {
                let oy = sy * effective_scale + dy;
                for dx in 0..effective_scale {
                    let ox = sx * effective_scale + dx;
                    let idx = (oy * out_w + ox) * 4;
                    rgba[idx] = c.r;
                    rgba[idx + 1] = c.g;
                    rgba[idx + 2] = c.b;
                    rgba[idx + 3] = c.a;
                }
            }
        }
    }
    encode_png(out_w, out_h, &rgba).ok()
}

fn execute_layer_draw<F>(
    proj: &mut ProjectSession,
    layer_id: LayerId,
    region: Rect2i,
    undo_label: &'static str,
    args: &Value,
    draw_fn: F,
) -> Result<DrawExecOutcome, String>
where
    F: FnOnce(&mut PixelWriter<'_>),
{
    let dry_run = is_dry_run(args);
    let reject_on_clip = is_reject_on_clip(args);
    let has_constraints = assist::has_any_constraints(args);
    let preview_scale = args
        .get("preview_scale")
        .and_then(|v| v.as_u64())
        .filter(|&s| s > 0)
        .map(|s| s.clamp(1, 32) as usize);

    {
        let layer = proj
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

    let (cw, ch) = proj.layers.canvas_size();
    let canvas_rect = Rect2i::new(0, 0, cw as i32, ch as i32);
    let clamped = region.intersection(canvas_rect);

    let constraints = if has_constraints {
        let expand = get_constraint_field(args, "max_expand_px")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .max(0) as i32;
        let mask_rect = if clamped.is_empty() {
            canvas_rect
        } else {
            Rect2i::new(
                clamped.x.saturating_sub(expand),
                clamped.y.saturating_sub(expand),
                clamped.w.saturating_add(expand.saturating_mul(2)),
                clamped.h.saturating_add(expand.saturating_mul(2)),
            )
            .intersection(canvas_rect)
        };
        Some(assist::parse_constraints(proj, args, mask_rect)?)
    } else {
        None
    };

    if clamped.is_empty() {
        return Ok(DrawExecOutcome {
            changed: false,
            dry_run,
            constrained: has_constraints,
            pixels_written: 0,
            clipped_pixels: 0,
            rejected_coords: Vec::new(),
            preview_png: None,
        });
    }

    let track_stats = has_constraints || dry_run || reject_on_clip;

    if dry_run || (has_constraints && reject_on_clip) {
        let mut temp = proj
            .layers
            .layer(layer_id)
            .unwrap()
            .buffer
            .duplicate();
        let stats = {
            let mut writer = PixelWriter::new(&mut temp, constraints.as_ref(), clamped, track_stats);
            draw_fn(&mut writer);
            writer.stats
        };

        if reject_on_clip && stats.clipped_pixels > 0 {
            return Err(format!(
                "draw aborted by reject_on_clip: {} pixel(s) outside allowed mask/constraints; sample coords: {:?}",
                stats.clipped_pixels, stats.rejected_coords
            ));
        }

        let changed = {
            let orig = &proj.layers.layer(layer_id).unwrap().buffer;
            buffer_region_changed(orig, &temp, clamped)
        };

        if dry_run {
            let preview_png = preview_scale.and_then(|s| render_preview_png(&temp, clamped, s));
            return Ok(DrawExecOutcome {
                changed,
                dry_run: true,
                constrained: has_constraints,
                pixels_written: stats.pixels_written,
                clipped_pixels: stats.clipped_pixels,
                rejected_coords: stats.rejected_coords,
                preview_png,
            });
        }

        let committed = edit_layer_region_undoable(proj, layer_id, clamped, undo_label, |buf| {
            for py in clamped.y..clamped.bottom() {
                for px in clamped.x..clamped.right() {
                    if let Some(c) = temp.get_pixel(px as usize, py as usize) {
                        buf.set_pixel(px as usize, py as usize, c);
                    }
                }
            }
        })?;
        return Ok(DrawExecOutcome {
            changed: committed,
            dry_run: false,
            constrained: has_constraints,
            pixels_written: stats.pixels_written,
            clipped_pixels: stats.clipped_pixels,
            rejected_coords: stats.rejected_coords,
            preview_png: None,
        });
    }

    let mut stats = ConstrainedStats::new();
    let changed = edit_layer_region_undoable(proj, layer_id, region, undo_label, |buf| {
        let mut writer = PixelWriter::new(buf, constraints.as_ref(), clamped, track_stats);
        draw_fn(&mut writer);
        stats = writer.stats;
    })?;

    Ok(DrawExecOutcome {
        changed,
        dry_run: false,
        constrained: has_constraints,
        pixels_written: stats.pixels_written,
        clipped_pixels: stats.clipped_pixels,
        rejected_coords: stats.rejected_coords,
        preview_png: None,
    })
}

fn finish_draw_result(mut base: Value, outcome: DrawExecOutcome) -> (ToolCallResult, bool) {
    if let Some(obj) = base.as_object_mut() {
        if outcome.dry_run {
            obj.insert("dry_run".to_owned(), json!(true));
            obj.insert("pixels_written".to_owned(), json!(outcome.pixels_written));
            obj.insert("clipped_pixels".to_owned(), json!(outcome.clipped_pixels));
            obj.insert("rejected_coords".to_owned(), json!(outcome.rejected_coords));
            obj.insert("changed".to_owned(), json!(outcome.changed));
        } else if outcome.constrained {
            obj.insert("pixels_written".to_owned(), json!(outcome.pixels_written));
            obj.insert("clipped_pixels".to_owned(), json!(outcome.clipped_pixels));
            obj.insert("rejected_coords".to_owned(), json!(outcome.rejected_coords));
        }
    }
    let dirty = !outcome.dry_run && outcome.changed;
    if let Some(png_bytes) = outcome.preview_png {
        (ToolCallResult::image_png(&png_bytes, Some(base)), dirty)
    } else {
        (ToolCallResult::json(&base), dirty)
    }
}

fn handle_draw_pixels(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(items) = args.get("pixels").and_then(|v| v.as_array()) else {
        return (ToolCallResult::error("pixels array is required"), false);
    };
    if items.is_empty() {
        if is_dry_run(args) {
            return (
                ToolCallResult::json(&json!({
                    "drawn": 0,
                    "dry_run": true,
                    "pixels_written": 0,
                    "clipped_pixels": 0,
                    "rejected_coords": [],
                    "changed": false
                })),
                false,
            );
        }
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
    let region = Rect2i::new(
        min_x,
        min_y,
        max_x.saturating_sub(min_x).saturating_add(1),
        max_y.saturating_sub(min_y).saturating_add(1),
    );
    let count = parsed.len();
    match execute_layer_draw(proj, layer_id, region, "MCP Draw Pixels", args, |writer| {
        for (x, y, color) in parsed {
            writer.write(x, y, color, blend);
        }
    }) {
        Ok(outcome) => finish_draw_result(
            json!({ "drawn": count, "changed": outcome.changed }),
            outcome,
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
                Ok(img) => {
                    if img.width > MAX_BLIT_DIM
                        || img.height > MAX_BLIT_DIM
                        || img
                            .width
                            .checked_mul(img.height)
                            .is_none_or(|p| p > MAX_BLIT_PIXELS)
                    {
                        return (
                            ToolCallResult::error(format!(
                                "PNG blit dimensions {}x{} exceed maximum {MAX_BLIT_DIM}x{MAX_BLIT_DIM}",
                                img.width, img.height
                            )),
                            false,
                        );
                    }
                    (img.width, img.height, img.rgba)
                }
                Err(e) => return (ToolCallResult::error(format!("invalid PNG: {e}")), false),
            }
        } else if let Some(rows) = args.get("rows").and_then(|v| v.as_array()) {
            if rows.is_empty() {
                return (ToolCallResult::error("rows must not be empty"), false);
            }
            let h = rows.len();
            let Some(first_row) = rows[0].as_array() else {
                return (ToolCallResult::error("rows[0] must be an array"), false);
            };
            let w = first_row.len();
            if w == 0 {
                return (ToolCallResult::error("rows[0] must not be empty"), false);
            }
            if w > MAX_BLIT_DIM || h > MAX_BLIT_DIM {
                return (
                    ToolCallResult::error(format!(
                        "blit dimensions {w}x{h} exceed maximum {MAX_BLIT_DIM}x{MAX_BLIT_DIM}"
                    )),
                    false,
                );
            }
            let Some(byte_len) = w
                .checked_mul(h)
                .filter(|&p| p <= MAX_BLIT_PIXELS)
                .and_then(|p| p.checked_mul(4))
            else {
                return (
                    ToolCallResult::error(format!(
                        "blit pixel count {w}x{h} exceeds maximum {MAX_BLIT_PIXELS}"
                    )),
                    false,
                );
            };
            for (ry, row_val) in rows.iter().enumerate() {
                let Some(row) = row_val.as_array() else {
                    return (
                        ToolCallResult::error(format!("rows[{ry}] must be an array")),
                        false,
                    );
                };
                if row.len() != w {
                    return (
                        ToolCallResult::error(format!(
                            "ragged rows: rows[{ry}] has length {}, expected {w}",
                            row.len()
                        )),
                        false,
                    );
                }
            }
            let mut bytes = vec![0u8; byte_len];
            for (ry, row_val) in rows.iter().enumerate() {
                let row = row_val.as_array().unwrap();
                for (rx, cell) in row.iter().enumerate() {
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
    let (cw, ch) = proj.layers.canvas_size();
    let region = i64_bounds_to_canvas_rect(
        dst_x as i64,
        dst_y as i64,
        (dst_x as i64).saturating_add(src_w as i64).saturating_sub(1),
        (dst_y as i64).saturating_add(src_h as i64).saturating_sub(1),
        0,
        cw,
        ch,
    );
    match execute_layer_draw(proj, layer_id, region, "MCP Blit", args, |writer| {
        for sy in 0..src_h {
            let ty = dst_y.saturating_add(sy as i32);
            for sx in 0..src_w {
                let tx = dst_x.saturating_add(sx as i32);
                let idx = (sy * src_w + sx) * 4;
                let src = Color::rgba(rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]);
                if blend && src.a == 0 {
                    continue;
                }
                writer.write(tx, ty, src, blend);
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(
            json!({
                "blitted": true,
                "x": dst_x,
                "y": dst_y,
                "width": src_w,
                "height": src_h,
                "changed": outcome.changed
            }),
            outcome,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn clip_line_to_box(
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    min_v: i64,
    max_v: i64,
) -> Option<(i64, i64, i64, i64)> {
    if x0 >= min_v
        && x0 <= max_v
        && x1 >= min_v
        && x1 <= max_v
        && y0 >= min_v
        && y0 <= max_v
        && y1 >= min_v
        && y1 <= max_v
    {
        return Some((x0, y0, x1, y1));
    }
    let dx = (x1 - x0) as f64;
    let dy = (y1 - y0) as f64;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let min_f = min_v as f64;
    let max_f = max_v as f64;
    let checks = [
        (-dx, x0 as f64 - min_f),
        (dx, max_f - x0 as f64),
        (-dy, y0 as f64 - min_f),
        (dy, max_f - y0 as f64),
    ];
    for (p, q) in checks {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    let cx0 = (x0 as f64 + t0 * dx).round() as i64;
    let cy0 = (y0 as f64 + t0 * dy).round() as i64;
    let cx1 = (x0 as f64 + t1 * dx).round() as i64;
    let cy1 = (y0 as f64 + t1 * dy).round() as i64;
    Some((
        cx0.clamp(min_v, max_v),
        cy0.clamp(min_v, max_v),
        cx1.clamp(min_v, max_v),
        cy1.clamp(min_v, max_v),
    ))
}

fn i64_bounds_to_canvas_rect(
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    pad: i64,
    cw: usize,
    ch: usize,
) -> Rect2i {
    let x0 = min_x.saturating_sub(pad).max(0).min(cw as i64);
    let y0 = min_y.saturating_sub(pad).max(0).min(ch as i64);
    let x1 = max_x.saturating_add(pad).saturating_add(1).max(0).min(cw as i64);
    let y1 = max_y.saturating_add(pad).saturating_add(1).max(0).min(ch as i64);
    Rect2i::new(
        x0 as i32,
        y0 as i32,
        (x1 - x0).max(0) as i32,
        (y1 - y0).max(0) as i32,
    )
}

fn bresenham_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let Some((mut x, mut y, x1, y1)) = clip_line_to_box(
        x0 as i64,
        y0 as i64,
        x1 as i64,
        y1 as i64,
        -LINE_CLIP_BOUND,
        LINE_CLIP_BOUND,
    ) else {
        return Vec::new();
    };
    let dx = (x1 - x).abs();
    let dy = -(y1 - y).abs();
    let sx: i64 = if x < x1 { 1 } else { -1 };
    let sy: i64 = if y < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let est = (dx.max(-dy) as usize).saturating_add(1).min(MAX_LINE_POINTS);
    let mut pts = Vec::with_capacity(est);
    loop {
        if pts.len() >= MAX_LINE_POINTS {
            break;
        }
        pts.push((x as i32, y as i32));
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
        args.get("x0")
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        args.get("y0")
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        args.get("x1")
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        args.get("y1")
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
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
    let pad = brush.size as i64;
    let min_x = (x0 as i64).min(x1 as i64);
    let max_x = (x0 as i64).max(x1 as i64);
    let min_y = (y0 as i64).min(y1 as i64);
    let max_y = (y0 as i64).max(y1 as i64);
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let region = i64_bounds_to_canvas_rect(min_x, min_y, max_x, max_y, pad, cw, ch);
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let pts = bresenham_points(x0, y0, x1, y1);
    let offsets = brush.stamp_offsets();
    match execute_layer_draw(proj, layer_id, region, "MCP Line", args, |writer| {
        for (px, py) in pts {
            writer.stamp_brush(brush, &offsets, px, py, color, erase);
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_rect(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x), Some(y), Some(w), Some(h)) = (
        args.get("x").and_then(|v| v.as_i64()),
        args.get("y").and_then(|v| v.as_i64()),
        args.get("width").and_then(|v| v.as_i64()),
        args.get("height").and_then(|v| v.as_i64()),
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
        .max(1);

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let (cw, ch) = proj.layers.canvas_size();
    let x_end = x.saturating_add(w);
    let y_end = y.saturating_add(h);
    let x0 = x.max(0).min(cw as i64);
    let y0 = y.max(0).min(ch as i64);
    let x1 = x_end.max(0).min(cw as i64);
    let y1 = y_end.max(0).min(ch as i64);
    let region = Rect2i::new(x0 as i32, y0 as i32, (x1 - x0).max(0) as i32, (y1 - y0).max(0) as i32);
    match execute_layer_draw(proj, layer_id, region, "MCP Rect", args, |writer| {
        let left_edge = x.saturating_add(thickness);
        let right_edge = x_end.saturating_sub(thickness);
        let top_edge = y.saturating_add(thickness);
        let bottom_edge = y_end.saturating_sub(thickness);
        for py in y0..y1 {
            for px in x0..x1 {
                let on_edge = px < left_edge
                    || px >= right_edge
                    || py < top_edge
                    || py >= bottom_edge;
                if filled || on_edge {
                    writer.write(px as i32, py as i32, color, false);
                }
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_ellipse(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let (Some(x), Some(y), Some(w), Some(h)) = (
        args.get("x").and_then(|v| v.as_i64()),
        args.get("y").and_then(|v| v.as_i64()),
        args.get("width").and_then(|v| v.as_i64()),
        args.get("height").and_then(|v| v.as_i64()),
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
    let (cw, ch) = proj.layers.canvas_size();
    let x0 = x.max(0).min(cw as i64);
    let y0 = y.max(0).min(ch as i64);
    let x1 = x.saturating_add(w).max(0).min(cw as i64);
    let y1 = y.saturating_add(h).max(0).min(ch as i64);
    let region = Rect2i::new(x0 as i32, y0 as i32, (x1 - x0).max(0) as i32, (y1 - y0).max(0) as i32);
    let cx = x as f64 + (w as f64 - 1.0) * 0.5;
    let cy = y as f64 + (h as f64 - 1.0) * 0.5;
    let rx = (w as f64 * 0.5).max(0.5);
    let ry = (h as f64 * 0.5).max(0.5);

    match execute_layer_draw(proj, layer_id, region, "MCP Ellipse", args, |writer| {
        let inside = |px: i64, py: i64| -> bool {
            let dx = (px as f64 - cx) / rx;
            let dy = (py as f64 - cy) / ry;
            dx * dx + dy * dy <= 1.0
        };
        for py in y0..y1 {
            for px in x0..x1 {
                if !inside(px, py) {
                    continue;
                }
                if filled {
                    writer.write(px as i32, py as i32, color, false);
                } else {
                    let is_border = !inside(px - 1, py)
                        || !inside(px + 1, py)
                        || !inside(px, py - 1)
                        || !inside(px, py + 1);
                    if is_border {
                        writer.write(px as i32, py as i32, color, false);
                    }
                }
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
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
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for p in pts_val {
        let Some(arr) = p.as_array() else {
            return (ToolCallResult::error("each point must be [x, y]"), false);
        };
        let (Some(px), Some(py)) = (
            arr.first().and_then(|v| v.as_i64()),
            arr.get(1).and_then(|v| v.as_i64()),
        ) else {
            return (ToolCallResult::error("invalid point coordinates"), false);
        };
        let px_i32 = px.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let py_i32 = py.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        min_x = min_x.min(px_i32 as i64);
        min_y = min_y.min(py_i32 as i64);
        max_x = max_x.max(px_i32 as i64);
        max_y = max_y.max(py_i32 as i64);
        pts.push((px_i32, py_i32));
    }

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let (cw, ch) = proj.layers.canvas_size();
    let x0 = min_x.max(0).min(cw as i64);
    let y0 = min_y.max(0).min(ch as i64);
    let x1 = max_x.saturating_add(1).max(0).min(cw as i64);
    let y1 = max_y.saturating_add(1).max(0).min(ch as i64);
    let region = Rect2i::new(x0 as i32, y0 as i32, (x1 - x0).max(0) as i32, (y1 - y0).max(0) as i32);
    match execute_layer_draw(proj, layer_id, region, "MCP Polygon", args, |writer| {
        if filled {
            for py in y0..y1 {
                for px in x0..x1 {
                    if crate::core::selection_ops::point_in_polygon(
                        &pts,
                        px as f64 + 0.5,
                        py as f64 + 0.5,
                    ) {
                        writer.write(px as i32, py as i32, color, false);
                    }
                }
            }
        }
        for i in 0..pts.len() {
            let (lx0, ly0) = pts[i];
            let (lx1, ly1) = pts[(i + 1) % pts.len()];
            for (px, py) in bresenham_points(lx0, ly0, lx1, ly1) {
                if filled
                    && crate::core::selection_ops::point_in_polygon(
                        &pts,
                        px as f64 + 0.5,
                        py as f64 + 0.5,
                    )
                {
                    continue;
                }
                writer.write(px, py, color, false);
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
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
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for p in pts_val {
        let Some(arr) = p.as_array() else {
            return (ToolCallResult::error("each point must be [x, y]"), false);
        };
        let (Some(px), Some(py)) = (
            arr.first().and_then(|v| v.as_i64()),
            arr.get(1).and_then(|v| v.as_i64()),
        ) else {
            return (ToolCallResult::error("invalid point coordinates"), false);
        };
        let px_i32 = px.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let py_i32 = py.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        min_x = min_x.min(px_i32 as i64);
        min_y = min_y.min(py_i32 as i64);
        max_x = max_x.max(px_i32 as i64);
        max_y = max_y.max(py_i32 as i64);
        pts.push((px_i32, py_i32));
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
    let pad = brush.size as i64;
    let (cw, ch) = proj.layers.canvas_size();
    let region = i64_bounds_to_canvas_rect(min_x, min_y, max_x, max_y, pad, cw, ch);
    let offsets = brush.stamp_offsets();
    match execute_layer_draw(proj, layer_id, region, "MCP Stroke", args, |writer| {
        if pts.len() == 1 {
            let (px, py) = pts[0];
            writer.stamp_brush(brush, &offsets, px, py, color, erase);
        } else {
            for win in pts.windows(2) {
                for (px, py) in bresenham_points(win[0].0, win[0].1, win[1].0, win[1].1) {
                    writer.stamp_brush(brush, &offsets, px, py, color, erase);
                }
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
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

    let use_constrained =
        assist::has_any_constraints(args) || is_dry_run(args) || is_reject_on_clip(args);

    if !use_constrained {
        if contiguous {
            let cmd_opt = {
                let layer = proj.layers.layer_mut(layer_id).unwrap();
                fill_command(layer_id, &mut layer.buffer, x, y, color, tolerance, false)
            };
            if let Some(cmd) = cmd_opt {
                proj.undo.push(Box::new(cmd));
                proj.mark_dirty();
                return (ToolCallResult::json(&json!({ "filled": true })), true);
            } else {
                return (ToolCallResult::json(&json!({ "filled": false })), false);
            }
        } else {
            let (cw, ch) = proj.layers.canvas_size();
            let full = Rect2i::new(0, 0, cw as i32, ch as i32);
            return match edit_layer_region_undoable(proj, layer_id, full, "MCP Fill Global", |buf| {
                let _ = fill_replace_all(buf, x, y, color, tolerance);
            }) {
                Ok(changed) => (ToolCallResult::json(&json!({ "filled": changed })), changed),
                Err(e) => (ToolCallResult::error(e), false),
            };
        }
    }

    let (cw, ch) = proj.layers.canvas_size();
    let full = Rect2i::new(0, 0, cw as i32, ch as i32);
    let label = if contiguous {
        "MCP Fill"
    } else {
        "MCP Fill Global"
    };
    match execute_layer_draw(proj, layer_id, full, label, args, |writer| {
        let (bw, bh) = (writer.buf.width() as i32, writer.buf.height() as i32);
        if x < 0 || y < 0 || x >= bw || y >= bh {
            return;
        }
        let seed = writer
            .buf
            .get_pixel(x as usize, y as usize)
            .unwrap_or_default();
        let target_color = writer.resolve_color(color);

        if contiguous {
            if !writer.allows(x, y) {
                writer.stats.record_rejected(x, y);
                return;
            }
            if seed == target_color {
                return;
            }
            let uw = bw as usize;
            let uh = bh as usize;
            let mut visited = vec![false; uw * uh];
            visited[(y as usize) * uw + (x as usize)] = true;
            let mut stack = vec![(x, y)];
            let mut to_fill = vec![(x, y)];
            while let Some((cx, cy)) = stack.pop() {
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nx = cx + dx;
                    let ny = cy + dy;
                    if nx < 0 || ny < 0 || nx >= bw || ny >= bh {
                        continue;
                    }
                    let idx = (ny as usize) * uw + (nx as usize);
                    if visited[idx] {
                        continue;
                    }
                    let Some(c) = writer.buf.get_pixel(nx as usize, ny as usize) else {
                        continue;
                    };
                    if !crate::core::selection_ops::within_tolerance(c, seed, tolerance) {
                        continue;
                    }
                    visited[idx] = true;
                    if !writer.allows(nx, ny) {
                        writer.stats.record_rejected(nx, ny);
                        continue;
                    }
                    stack.push((nx, ny));
                    to_fill.push((nx, ny));
                }
            }
            for (px, py) in to_fill {
                writer.write(px, py, color, false);
            }
        } else {
            if seed == target_color && tolerance == 0 {
                return;
            }
            let mut matches = Vec::new();
            for py in 0..bh {
                for px in 0..bw {
                    if let Some(c) = writer.buf.get_pixel(px as usize, py as usize) {
                        if crate::core::selection_ops::within_tolerance(c, seed, tolerance) {
                            matches.push((px, py));
                        }
                    }
                }
            }
            for (px, py) in matches {
                writer.write(px, py, color, false);
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "filled": outcome.changed }), outcome),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_draw_text(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return (ToolCallResult::error("text is required"), false);
    };
    if text.len() > MAX_TEXT_BYTES {
        return (
            ToolCallResult::error(format!(
                "text length {} bytes exceeds maximum {MAX_TEXT_BYTES}",
                text.len()
            )),
            false,
        );
    }
    let line_count = text.split('\n').count();
    if line_count > MAX_TEXT_LINES {
        return (
            ToolCallResult::error(format!(
                "text line count {line_count} exceeds maximum {MAX_TEXT_LINES}"
            )),
            false,
        );
    }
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
        let mut payload = json!({ "rendered": false, "width": 0, "height": 0 });
        if is_dry_run(args) {
            payload["dry_run"] = json!(true);
            payload["pixels_written"] = json!(0);
            payload["clipped_pixels"] = json!(0);
            payload["rejected_coords"] = json!([]);
            payload["changed"] = json!(false);
        }
        return (ToolCallResult::json(&payload), false);
    }

    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let region = Rect2i::new(x, y, layout.width as i32, layout.height as i32);
    match execute_layer_draw(proj, layer_id, region, "MCP Text", args, |writer| {
        let (lw, lh) = (layout.width as usize, layout.height as usize);
        for sy in 0..lh {
            let ty = y.saturating_add(sy as i32);
            for sx in 0..lw {
                let tx = x.saturating_add(sx as i32);
                let idx = (sy * lw + sx) * 4;
                let src = Color::rgba(
                    layout.rgba[idx],
                    layout.rgba[idx + 1],
                    layout.rgba[idx + 2],
                    layout.rgba[idx + 3],
                );
                if src.a > 0 {
                    writer.write(tx, ty, src, true);
                }
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(
            json!({
                "rendered": true,
                "width": layout.width,
                "height": layout.height,
                "changed": outcome.changed
            }),
            outcome,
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
    match execute_layer_draw(proj, layer_id, full, "MCP Replace Color", args, |writer| {
        let (bw, bh) = (writer.buf.width(), writer.buf.height());
        let mut targets = Vec::new();
        for py in 0..bh {
            for px in 0..bw {
                if let Some(c) = writer.buf.get_pixel(px, py) {
                    if crate::core::selection_ops::within_tolerance(c, from_c, tol) {
                        targets.push((px as i32, py as i32));
                    }
                }
            }
        }
        for (px, py) in targets {
            writer.write(px, py, to_c, false);
        }
    }) {
        Ok(outcome) => finish_draw_result(
            json!({ "replaced": outcome.pixels_written, "changed": outcome.changed }),
            outcome,
        ),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn collect_unknown_symbols(text: &str, lookup: &BTreeMap<char, Option<Color>>) -> Vec<char> {
    let raw_lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if raw_lines.is_empty() {
        return Vec::new();
    }
    let first_tokens: Vec<&str> = raw_lines[0].split_whitespace().collect();
    let skip_first = raw_lines.len() >= 2
        && !first_tokens.is_empty()
        && first_tokens
            .iter()
            .all(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        && !first_tokens
            .iter()
            .all(|t| t.len() == 1 && t.chars().next().is_some_and(|c| lookup.contains_key(&c)));
    let data_lines = if skip_first {
        &raw_lines[1..]
    } else {
        &raw_lines[..]
    };

    let mut unknowns = BTreeSet::new();
    for line in data_lines {
        let mut tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 2
            && !tokens[0].is_empty()
            && tokens[0].chars().all(|c| c.is_ascii_digit())
            && (tokens[0].len() > 1
                || tokens[0]
                    .chars()
                    .next()
                    .is_some_and(|c| !lookup.contains_key(&c)))
        {
            tokens.remove(0);
        }
        let chars_iter: Vec<char> = if tokens.len() == 1 {
            tokens[0].chars().collect()
        } else {
            tokens.iter().filter_map(|t| t.chars().next()).collect()
        };
        for ch in chars_iter {
            if !lookup.contains_key(&ch) && ch != '.' {
                unknowns.insert(ch);
            }
        }
    }
    unknowns.into_iter().collect()
}

fn parse_ascii_grid_checked(
    text: &str,
    expected_w: Option<usize>,
    expected_h: Option<usize>,
    lookup: &BTreeMap<char, Option<Color>>,
) -> Result<Vec<Vec<Option<Color>>>, String> {
    match parse_ascii_grid(text, expected_w, expected_h, lookup) {
        Ok(rows) => Ok(rows),
        Err(err) => {
            if err.starts_with("unknown symbol") {
                let unknowns = collect_unknown_symbols(text, lookup);
                if !unknowns.is_empty() {
                    return Err(format!("{err}; unknown symbols: {unknowns:?}"));
                }
            }
            Err(err)
        }
    }
}

fn parse_compact_rows_char_by_char(
    row_strs: &[&str],
    expected_w: Option<usize>,
    expected_h: Option<usize>,
    lookup: &BTreeMap<char, Option<Color>>,
) -> Result<Vec<Vec<Option<Color>>>, String> {
    if let Some(eh) = expected_h {
        if row_strs.len() != eh {
            return Err(format!(
                "grid height mismatch: expected {eh}, got {}",
                row_strs.len()
            ));
        }
    }
    let mut out = Vec::with_capacity(row_strs.len());
    let mut first_unknown: Option<(char, usize, usize)> = None;
    let mut all_unknowns = BTreeSet::new();

    for (ry, row_str) in row_strs.iter().enumerate() {
        let chars: Vec<char> = row_str.chars().collect();
        if let Some(ew) = expected_w {
            if chars.len() != ew {
                return Err(format!(
                    "grid width mismatch at row {ry}: expected {ew}, got {}",
                    chars.len()
                ));
            }
        }
        let mut parsed_row = Vec::with_capacity(chars.len());
        for (rx, ch) in chars.into_iter().enumerate() {
            if let Some(&entry) = lookup.get(&ch) {
                parsed_row.push(entry);
            } else {
                if first_unknown.is_none() {
                    first_unknown = Some((ch, ry, rx));
                }
                all_unknowns.insert(ch);
            }
        }
        out.push(parsed_row);
    }

    if let Some((ch, ry, rx)) = first_unknown {
        let list: Vec<char> = all_unknowns.into_iter().collect();
        return Err(format!(
            "unknown symbol '{ch}' at row {ry}, col {rx}; unknown symbols: {list:?}"
        ));
    }
    Ok(out)
}

fn handle_draw_ascii_grid(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let use_project_symbols = args
        .get("use_project_symbols")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let legend_obj = args
        .get("legend")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_object()
                .ok_or_else(|| "legend must be a JSON object".to_owned())
        })
        .transpose();
    let legend_obj = match legend_obj {
        Ok(o) => o,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    if !use_project_symbols && legend_obj.is_none() {
        return (
            ToolCallResult::error("provide 'legend' object or set 'use_project_symbols': true"),
            false,
        );
    }

    let clear_transparent = args
        .get("clear_transparent")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let strict_size = args
        .get("strict_size")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let proj = store.current_mut();
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut lookup: BTreeMap<char, Option<Color>> = BTreeMap::new();
    if use_project_symbols {
        lookup.insert('.', None);
        for (&ch, &rgba) in &proj.assist.palette_symbols.symbols {
            lookup.insert(ch, Some(Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3])));
        }
    }
    if let Some(obj) = legend_obj {
        for (k, v) in obj {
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
                lookup.insert(ch, None);
            } else {
                match parse_color(v) {
                    Ok(c) => {
                        lookup.insert(ch, Some(c));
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
    }

    let (origin_x, origin_y, target_size) =
        if let Some(reg) = args.get("region").filter(|v| !v.is_null()) {
            let Some(col) = reg.get("col").and_then(|v| v.as_u64()) else {
                return (ToolCallResult::error("region.col required"), false);
            };
            let Some(row) = reg.get("row").and_then(|v| v.as_u64()) else {
                return (ToolCallResult::error("region.row required"), false);
            };
            let tw = proj.tile_size.w.max(1) as i32;
            let th = proj.tile_size.h.max(1) as i32;
            (
                (col as i32).saturating_mul(tw),
                (row as i32).saturating_mul(th),
                Some((tw as usize, th as usize)),
            )
        } else if let Some(rect) = args.get("rect").filter(|v| !v.is_null()) {
            let (Some(rx), Some(ry), Some(rw), Some(rh)) = (
                rect.get("x").and_then(|v| v.as_i64()).map(|v| v as i32),
                rect.get("y").and_then(|v| v.as_i64()).map(|v| v as i32),
                rect.get("width").and_then(|v| v.as_i64()).map(|v| v as i32),
                rect.get("height").and_then(|v| v.as_i64()).map(|v| v as i32),
            ) else {
                return (
                    ToolCallResult::error("rect requires integer x, y, width, height"),
                    false,
                );
            };
            if rw <= 0 || rh <= 0 {
                return (
                    ToolCallResult::error("rect width and height must be positive"),
                    false,
                );
            }
            (rx, ry, Some((rw as usize, rh as usize)))
        } else {
            (
                args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                None,
            )
        };

    let (expected_w, expected_h) = if strict_size {
        match target_size {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let lookup_has_space = lookup.contains_key(&' ');
    let has_patch_rows = args.get("patch_rows").is_some_and(|v| !v.is_null());
    let has_grid = args.get("grid").is_some_and(|v| !v.is_null());
    let has_rows = args.get("rows").is_some_and(|v| !v.is_null());

    let mut is_patch_mode = false;
    let parsed_entries: Vec<(i32, Vec<Option<Color>>)> = if has_patch_rows {
        is_patch_mode = true;
        let Some(patches) = args.get("patch_rows").and_then(|v| v.as_array()) else {
            return (ToolCallResult::error("patch_rows must be an array"), false);
        };
        if patches.is_empty() {
            let mut empty_res = json!({
                "pixels_written": 0,
                "patched_rows": 0,
                "width": 0,
                "height": 0,
                "origin": { "x": origin_x, "y": origin_y },
                "changed": false
            });
            if is_dry_run(args) {
                if let Some(obj) = empty_res.as_object_mut() {
                    obj.insert("dry_run".to_owned(), json!(true));
                    obj.insert("clipped_pixels".to_owned(), json!(0));
                    obj.insert("rejected_coords".to_owned(), json!([]));
                }
            }
            return (ToolCallResult::json(&empty_res), false);
        }
        let mut entries = Vec::with_capacity(patches.len());
        for (idx, item) in patches.iter().enumerate() {
            let Some(local_y) = item.get("y").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return (
                    ToolCallResult::error(format!("patch_rows[{idx}].y must be an integer")),
                    false,
                );
            };
            let Some(row_str) = item.get("row").and_then(|v| v.as_str()) else {
                return (
                    ToolCallResult::error(format!("patch_rows[{idx}].row must be a string")),
                    false,
                );
            };
            if let Some(eh) = expected_h {
                if local_y < 0 || local_y >= eh as i32 {
                    return (
                        ToolCallResult::error(format!(
                            "patch_rows[{idx}].y ({local_y}) out of range 0..{eh} for strict_size"
                        )),
                        false,
                    );
                }
            }
            let row_parsed = if lookup_has_space {
                match parse_compact_rows_char_by_char(&[row_str], expected_w, Some(1), &lookup) {
                    Ok(mut r) => r.remove(0),
                    Err(e) => {
                        return (
                            ToolCallResult::error(format!("patch_rows[{idx}] (y={local_y}): {e}")),
                            false,
                        );
                    }
                }
            } else {
                match parse_ascii_grid_checked(row_str, expected_w, Some(1), &lookup) {
                    Ok(mut r) => r.remove(0),
                    Err(e) => {
                        return (
                            ToolCallResult::error(format!("patch_rows[{idx}] (y={local_y}): {e}")),
                            false,
                        );
                    }
                }
            };
            entries.push((local_y, row_parsed));
        }
        entries
    } else if has_grid {
        let Some(grid_str) = args.get("grid").and_then(|v| v.as_str()) else {
            return (ToolCallResult::error("grid must be a string"), false);
        };
        let rows = match parse_ascii_grid_checked(grid_str, expected_w, expected_h, &lookup) {
            Ok(r) => r,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        rows.into_iter()
            .enumerate()
            .map(|(ry, row)| (ry as i32, row))
            .collect()
    } else if has_rows {
        let Some(rows_arr) = args.get("rows").and_then(|v| v.as_array()) else {
            return (ToolCallResult::error("rows must be an array of strings"), false);
        };
        if rows_arr.is_empty() {
            if let Some(eh) = expected_h {
                if eh > 0 {
                    return (
                        ToolCallResult::error(format!(
                            "grid height mismatch: expected {eh}, got 0"
                        )),
                        false,
                    );
                }
            }
            let mut empty_res = json!({
                "pixels_written": 0,
                "width": 0,
                "height": 0,
                "origin": { "x": origin_x, "y": origin_y },
                "changed": false
            });
            if is_dry_run(args) {
                if let Some(obj) = empty_res.as_object_mut() {
                    obj.insert("dry_run".to_owned(), json!(true));
                    obj.insert("clipped_pixels".to_owned(), json!(0));
                    obj.insert("rejected_coords".to_owned(), json!([]));
                }
            }
            return (ToolCallResult::json(&empty_res), false);
        }
        let mut row_strs = Vec::with_capacity(rows_arr.len());
        for (ry, row_val) in rows_arr.iter().enumerate() {
            let Some(s) = row_val.as_str() else {
                return (
                    ToolCallResult::error(format!("rows[{ry}] must be a string")),
                    false,
                );
            };
            row_strs.push(s);
        }
        if row_strs.iter().all(|s| s.is_empty()) {
            if strict_size && expected_w.is_some_and(|w| w > 0) {
                return (
                    ToolCallResult::error(format!(
                        "grid width mismatch: expected {}, got 0",
                        expected_w.unwrap()
                    )),
                    false,
                );
            }
            return (
                ToolCallResult::json(&json!({
                    "pixels_written": 0,
                    "width": 0,
                    "height": row_strs.len(),
                    "origin": { "x": origin_x, "y": origin_y },
                    "changed": false
                })),
                false,
            );
        }
        let parsed = if lookup_has_space {
            parse_compact_rows_char_by_char(&row_strs, expected_w, expected_h, &lookup)
        } else {
            let joined = row_strs.join("\n");
            parse_ascii_grid_checked(&joined, expected_w, expected_h, &lookup)
        };
        let rows = match parsed {
            Ok(r) => r,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        rows.into_iter()
            .enumerate()
            .map(|(ry, row)| (ry as i32, row))
            .collect()
    } else {
        return (
            ToolCallResult::error("provide one of 'rows', 'grid', or 'patch_rows'"),
            false,
        );
    };

    let max_w = parsed_entries
        .iter()
        .map(|(_, row)| row.len())
        .max()
        .unwrap_or(0);
    let height = parsed_entries.len();

    if max_w == 0 || height == 0 {
        let mut empty_res = json!({
            "pixels_written": 0,
            "width": max_w,
            "height": height,
            "origin": { "x": origin_x, "y": origin_y },
            "changed": false
        });
        if is_patch_mode {
            if let Some(obj) = empty_res.as_object_mut() {
                obj.insert("patched_rows".to_owned(), json!(height));
            }
        }
        return (ToolCallResult::json(&empty_res), false);
    }

    let min_py = parsed_entries
        .iter()
        .map(|(local_y, _)| origin_y + *local_y)
        .min()
        .unwrap_or(origin_y);
    let max_py = parsed_entries
        .iter()
        .map(|(local_y, _)| origin_y + *local_y)
        .max()
        .unwrap_or(origin_y);
    let bbox = Rect2i::new(origin_x, min_py, max_w as i32, (max_py - min_py + 1).max(1));

    match execute_layer_draw(proj, layer_id, bbox, "MCP Draw ASCII Grid", args, |writer| {
        for (local_y, row) in &parsed_entries {
            let py = origin_y + *local_y;
            for (rx, entry) in row.iter().enumerate() {
                let px = origin_x + rx as i32;
                match entry {
                    Some(color) => {
                        writer.write(px, py, *color, false);
                    }
                    None if clear_transparent => {
                        writer.write(px, py, Color::TRANSPARENT, false);
                    }
                    None => {}
                }
            }
        }
    }) {
        Ok(outcome) => {
            let mut base = json!({
                "pixels_written": outcome.pixels_written,
                "width": max_w,
                "height": height,
                "origin": { "x": origin_x, "y": origin_y },
                "changed": outcome.changed
            });
            if is_patch_mode {
                if let Some(obj) = base.as_object_mut() {
                    obj.insert("patched_rows".to_owned(), json!(parsed_entries.len()));
                }
            }
            finish_draw_result(base, outcome)
        }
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
    match execute_layer_draw(proj, layer_id, region, "MCP Clear", args, |writer| {
        let clamped = writer.edit_rect;
        for py in clamped.y..clamped.bottom() {
            for px in clamped.x..clamped.right() {
                writer.write(px, py, Color::TRANSPARENT, false);
            }
        }
    }) {
        Ok(outcome) => finish_draw_result(json!({ "changed": outcome.changed }), outcome),
        Err(e) => (ToolCallResult::error(e), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tilemap::TileSize;

    fn make_store(w: usize, h: usize) -> ProjectStore {
        let mut s = ProjectStore::default();
        let _ = s.new_project("DrawTest", w, h);
        s.current_mut().tile_size = TileSize::new(8, 8);
        s
    }

    fn call(store: &mut ProjectStore, name: &str, args: Value) -> (ToolCallResult, bool) {
        handle(store, name, &args).expect("draw tool handled")
    }

    fn call_json(store: &mut ProjectStore, name: &str, args: Value) -> Value {
        let (res, _) = call(store, name, args);
        assert!(!res.is_error, "tool {name} errored: {:?}", res.to_value());
        let val = res.to_value();
        serde_json::from_str(val["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn constrained_draw_alpha_lock_palette_lock_clip_forbid_and_reject_on_clip() {
        let mut store = make_store(16, 16);
        let base_id = store.current().layers.active_layer_id();
        store.current_mut().layers.set_name(base_id, "body");
        // Seed a 2x2 silhouette at (4..6, 4..6) on body
        call_json(
            &mut store,
            "draw_rect",
            json!({ "layer_name": "body", "x": 4, "y": 4, "width": 2, "height": 2, "color": "#224466" }),
        );

        // Add forbid layer with a forbidden pixel at (5, 4)
        let forbid_id = store.current_mut().layers.add_layer("head");
        store
            .current_mut()
            .layers
            .layer_mut(forbid_id)
            .unwrap()
            .buffer
            .set_pixel(5, 4, Color::rgb(255, 0, 0));

        // Add clothes layer and make it active
        let clothes_id = store.current_mut().layers.add_layer("clothes");
        store.current_mut().layers.set_active(clothes_id);

        // Draw single pixel at (7, 4) with clip_layer_name="body" & max_expand_px=2:
        // body has opaque pixel at (5, 4), distance 2 -> MUST be allowed!
        let r_expand = call_json(
            &mut store,
            "draw_pixels",
            json!({
                "pixels": [[7, 4, "#00ff00"]],
                "clip_layer_name": "body",
                "max_expand_px": 2
            }),
        );
        assert_eq!(r_expand["pixels_written"], 1);
        assert_eq!(r_expand["clipped_pixels"], 0);

        // Draw 4x4 rect over (3..7, 3..7) clipped to body (expand=0) and forbidding head:
        // body has 4 pixels: (4,4),(5,4),(4,5),(5,5); head forbids (5,4) -> 3 written, 13 clipped.
        // Also palette_lock snaps "#fe0101" to "#ff0000"
        let r_clip = call_json(
            &mut store,
            "draw_rect",
            json!({
                "x": 3, "y": 3, "width": 4, "height": 4,
                "color": "#fe0101",
                "clip_layer_name": "body",
                "forbid_layer_name": "head",
                "palette_lock": ["#ff0000", "#0000ff"]
            }),
        );
        assert_eq!(r_clip["pixels_written"], 3);
        assert_eq!(r_clip["clipped_pixels"], 13);
        let clothes_buf = &store.current().layers.layer(clothes_id).unwrap().buffer;
        assert_eq!(clothes_buf.get_pixel(4, 4), Some(Color::rgb(255, 0, 0)));
        assert_eq!(clothes_buf.get_pixel(5, 4), Some(Color::TRANSPARENT));

        // reject_on_clip: aborts without mutating canvas or pushing undo
        let undo_before = store.current().undo.undo_len();
        let (rej_res, rej_dirty) = call(
            &mut store,
            "draw_pixels",
            json!({
                "pixels": [[4, 4, "#0000ff"], [0, 0, "#0000ff"]],
                "clip_layer_name": "body",
                "reject_on_clip": true
            }),
        );
        assert!(rej_res.is_error);
        assert!(!rej_dirty);
        assert_eq!(store.current().undo.undo_len(), undo_before);
        // (4, 4) remained red, not overwritten to blue
        assert_eq!(
            store.current().layers.layer(clothes_id).unwrap().buffer.get_pixel(4, 4),
            Some(Color::rgb(255, 0, 0))
        );

        // alpha_lock: only existing opaque pixels on clothes are modified
        let r_al = call_json(
            &mut store,
            "draw_rect",
            json!({
                "x": 4, "y": 4, "width": 2, "height": 2,
                "color": "#0000ff",
                "alpha_lock": true
            }),
        );
        assert_eq!(r_al["pixels_written"], 3);
        assert_eq!(r_al["clipped_pixels"], 1);
    }

    #[test]
    fn dry_run_and_preview_scale_do_not_mutate_project_or_undo() {
        let mut store = make_store(16, 16);
        let undo_before = store.current().undo.undo_len();

        let (res, dirty) = call(
            &mut store,
            "draw_rect",
            json!({
                "x": 2, "y": 2, "width": 4, "height": 4,
                "color": "#ff00ff",
                "dry_run": true,
                "preview_scale": 2
            }),
        );
        assert!(!res.is_error);
        assert!(!dirty);
        assert_eq!(store.current().undo.undo_len(), undo_before);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(2, 2),
            Some(Color::TRANSPARENT)
        );
        let val = res.to_value();
        assert_eq!(val["content"].as_array().unwrap().len(), 2);
        assert_eq!(val["content"][1]["type"], "image");
        let meta: Value = serde_json::from_str(val["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(meta["dry_run"], true);
        assert_eq!(meta["pixels_written"], 16);
        assert_eq!(meta["changed"], true);

        // Constrained draw_fill dry_run also leaves canvas untouched
        let fill_dry = call_json(
            &mut store,
            "draw_fill",
            json!({ "x": 0, "y": 0, "color": "#112233", "dry_run": true }),
        );
        assert_eq!(fill_dry["dry_run"], true);
        assert_eq!(fill_dry["filled"], true);
        assert_eq!(fill_dry["pixels_written"], 256);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(0, 0),
            Some(Color::TRANSPARENT)
        );
    }

    #[test]
    fn draw_ascii_grid_spaced_ruled_project_symbols_patch_rows_and_strict_size() {
        let mut store = make_store(16, 8);
        // Register project palette symbols
        store
            .current_mut()
            .assist
            .palette_symbols
            .set_symbol('o', [10, 10, 10, 255], Some("outline".to_owned()))
            .unwrap();
        store
            .current_mut()
            .assist
            .palette_symbols
            .set_symbol('b', [50, 120, 220, 255], Some("base".to_owned()))
            .unwrap();

        // 1. Spaced & ruled multi-line grid with use_project_symbols + strict_size on 8x8 region (0, 0)
        let grid_text = "   0 1 2 3 4 5 6 7
00 . . o o o o . .
01 . o b b b b o .
02 . o b b b b o .
03 . o b b b b o .
04 . o b b b b o .
05 . o b b b b o .
06 . o b b b b o .
07 . . o o o o . .";
        let res = call_json(
            &mut store,
            "draw_ascii_grid",
            json!({
                "region": { "col": 0, "row": 0 },
                "use_project_symbols": true,
                "strict_size": true,
                "grid": grid_text
            }),
        );
        assert_eq!(res["width"], 8);
        assert_eq!(res["height"], 8);
        assert_eq!(res["changed"], true);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(2, 0),
            Some(Color::rgb(10, 10, 10))
        );
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(2, 1),
            Some(Color::rgb(50, 120, 220))
        );

        // 2. strict_size rejects wrong dimensions
        let (bad_size, _) = call(
            &mut store,
            "draw_ascii_grid",
            json!({
                "region": { "col": 0, "row": 0 },
                "use_project_symbols": true,
                "strict_size": true,
                "grid": ". o
o b"
            }),
        );
        assert!(bad_size.is_error);

        // 3. Unknown symbol validation reports row/col and unknown symbols list
        let (bad_sym, _) = call(
            &mut store,
            "draw_ascii_grid",
            json!({
                "region": { "col": 1, "row": 0 },
                "use_project_symbols": true,
                "grid": ". o X Y
o b o ."
            }),
        );
        assert!(bad_sym.is_error);
        let err_msg = bad_sym.to_value()["content"][0]["text"].as_str().unwrap().to_owned();
        assert!(err_msg.contains("X") && err_msg.contains("Y"), "err was: {err_msg}");

        // 4. patch_rows edits specific local rows inside region (0, 0) without rewriting all rows
        let patched = call_json(
            &mut store,
            "draw_ascii_grid",
            json!({
                "region": { "col": 0, "row": 0 },
                "use_project_symbols": true,
                "strict_size": true,
                "clear_transparent": true,
                "patch_rows": [
                    { "y": 2, "row": ". . o o o o . ." }
                ]
            }),
        );
        assert_eq!(patched["patched_rows"], 1);
        assert_eq!(patched["changed"], true);
        // Row 2 pixel (1, 2) was cleared to transparent, pixel (2, 2) is now outline
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(1, 2),
            Some(Color::TRANSPARENT)
        );
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(2, 2),
            Some(Color::rgb(10, 10, 10))
        );
        // Row 1 untouched!
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(2, 1),
            Some(Color::rgb(50, 120, 220))
        );
    }

    #[test]
    fn fill_reject_on_clip_and_clear_rect_text_constraints_dry_run() {
        let mut store = make_store(16, 16);
        let clip_id = store.current().layers.active_layer_id();
        store.current_mut().layers.set_name(clip_id, "clip");
        // Clip mask covers (2..6, 2..6)
        call_json(
            &mut store,
            "draw_rect",
            json!({ "layer_name": "clip", "x": 2, "y": 2, "width": 4, "height": 4, "color": "#112233" }),
        );

        let work_id = store.current_mut().layers.add_layer("work");
        store.current_mut().layers.set_active(work_id);

        // 1. Contiguous draw_fill starting inside clip mask hits boundary outside clip -> reject_on_clip aborts!
        let undo_before = store.current().undo.undo_len();
        let (fill_err, fill_mut) = call(
            &mut store,
            "draw_fill",
            json!({
                "layer_name": "work",
                "x": 3,
                "y": 3,
                "color": "#ff0000",
                "clip_layer_name": "clip",
                "reject_on_clip": true
            }),
        );
        assert!(fill_err.is_error, "expected reject_on_clip error on flood-fill boundary");
        assert!(!fill_mut);
        assert_eq!(store.current().undo.undo_len(), undo_before);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(3, 3),
            Some(Color::TRANSPARENT)
        );

        // Without reject_on_clip, fill succeeds inside clip and reports clipped_pixels > 0
        let fill_ok = call_json(
            &mut store,
            "draw_fill",
            json!({
                "layer_name": "work",
                "x": 3,
                "y": 3,
                "color": "#ff0000",
                "clip_layer_name": "clip"
            }),
        );
        assert_eq!(fill_ok["filled"], true);
        assert!(fill_ok["clipped_pixels"].as_u64().unwrap() > 0);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(3, 3),
            Some(Color::rgb(255, 0, 0))
        );
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(1, 3),
            Some(Color::TRANSPARENT)
        );

        // 2. draw_clear_rect respects forbid_layer_name, reject_on_clip, and dry_run
        let undo_clear = store.current().undo.undo_len();
        let (clr_rej, clr_rej_mut) = call(
            &mut store,
            "draw_clear_rect",
            json!({
                "layer_name": "work",
                "x": 2,
                "y": 2,
                "width": 4,
                "height": 4,
                "forbid_layer_name": "clip",
                "reject_on_clip": true
            }),
        );
        assert!(clr_rej.is_error);
        assert!(!clr_rej_mut);
        assert_eq!(store.current().undo.undo_len(), undo_clear);

        let (clr_dry_res, clr_dry_mut) = call(
            &mut store,
            "draw_clear_rect",
            json!({
                "layer_name": "work",
                "x": 2,
                "y": 2,
                "width": 4,
                "height": 4,
                "dry_run": true
            }),
        );
        assert!(!clr_dry_res.is_error);
        assert!(!clr_dry_mut);
        let clr_dry: Value = serde_json::from_str(
            clr_dry_res.to_value()["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(clr_dry["dry_run"], true);
        assert_eq!(clr_dry["changed"], true);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(3, 3),
            Some(Color::rgb(255, 0, 0))
        );

        // 3. draw_text supports dry_run and reject_on_clip
        let undo_txt = store.current().undo.undo_len();
        let (txt_dry_res, txt_dry_mut) = call(
            &mut store,
            "draw_text",
            json!({
                "layer_name": "work",
                "text": "H",
                "x": 0,
                "y": 0,
                "font_name": "Pixel 5x7",
                "font_size": 7,
                "color": "#00ff00",
                "dry_run": true
            }),
        );
        assert!(!txt_dry_res.is_error);
        assert!(!txt_dry_mut);
        let txt_dry: Value = serde_json::from_str(
            txt_dry_res.to_value()["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(txt_dry["dry_run"], true);
        assert!(txt_dry["pixels_written"].as_u64().unwrap() > 0);
        assert_eq!(store.current().undo.undo_len(), undo_txt);

        let (txt_rej, txt_rej_mut) = call(
            &mut store,
            "draw_text",
            json!({
                "layer_name": "work",
                "text": "H",
                "x": 0,
                "y": 0,
                "font_name": "Pixel 5x7",
                "font_size": 7,
                "color": "#00ff00",
                "clip_layer_name": "clip",
                "reject_on_clip": true
            }),
        );
        assert!(txt_rej.is_error);
        assert!(!txt_rej_mut);
        assert_eq!(store.current().undo.undo_len(), undo_txt);
    }

    #[test]
    fn draw_blit_rejects_ragged_non_array_and_oversized_rows() {
        let mut store = make_store(16, 16);

        // Ragged rows rejected before allocation
        let (ragged, ragged_mut) = call(
            &mut store,
            "draw_blit",
            json!({
                "x": 0,
                "y": 0,
                "rows": [
                    ["#ff0000", "#00ff00"],
                    ["#0000ff"]
                ]
            }),
        );
        assert!(ragged.is_error);
        assert!(!ragged_mut);

        // Non-array row rejected
        let (non_arr, _) = call(
            &mut store,
            "draw_blit",
            json!({
                "x": 0,
                "y": 0,
                "rows": [
                    ["#ff0000"],
                    "not_an_array"
                ]
            }),
        );
        assert!(non_arr.is_error);

        // Oversized width (> MAX_BLIT_DIM) rejected before allocation
        let wide_row = vec![json!("."); MAX_BLIT_DIM + 1];
        let (too_wide, _) = call(
            &mut store,
            "draw_blit",
            json!({ "x": 0, "y": 0, "rows": [wide_row] }),
        );
        assert!(too_wide.is_error);
    }

    #[test]
    fn draw_line_and_shapes_handle_extreme_i32_bounds_safely() {
        let mut store = make_store(16, 16);

        // Extreme i32::MIN..i32::MAX diagonal must not overflow or OOM and must clip to canvas
        let pts = bresenham_points(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        assert!(!pts.is_empty());
        assert!(pts.len() <= MAX_LINE_POINTS);
        assert!(bresenham_points(i32::MIN, 0, i32::MIN, 100).is_empty());

        let line_res = call_json(
            &mut store,
            "draw_line",
            json!({
                "x0": i32::MIN,
                "y0": i32::MIN,
                "x1": i32::MAX,
                "y1": i32::MAX,
                "color": "#ff0000"
            }),
        );
        assert_eq!(line_res["changed"], true);
        assert_eq!(
            store.current().layers.active_layer().buffer.get_pixel(0, 0),
            Some(Color::rgb(255, 0, 0))
        );

        // Huge rect, ellipse, and distant polygon vertices clip to canvas bounds without hanging
        let rect_res = call_json(
            &mut store,
            "draw_rect",
            json!({
                "x": -1_000_000_000,
                "y": -1_000_000_000,
                "width": 2_000_000_000,
                "height": 2_000_000_000,
                "color": "#00ff00",
                "filled": true
            }),
        );
        assert_eq!(rect_res["changed"], true);

        let ell_res = call_json(
            &mut store,
            "draw_ellipse",
            json!({
                "x": -1_000_000,
                "y": -1_000_000,
                "width": 2_000_016,
                "height": 2_000_016,
                "color": "#0000ff",
                "filled": true
            }),
        );
        assert_eq!(ell_res["changed"], true);

        let poly_res = call_json(
            &mut store,
            "draw_polygon",
            json!({
                "points": [[-1_000_000, -1_000_000], [1_000_000, -1_000_000], [0, 1_000_000]],
                "color": "#ffffff",
                "filled": true
            }),
        );
        assert_eq!(poly_res["changed"], true);
    }

    #[test]
    fn render_preview_png_clamps_scale_and_rejects_oversized_rect() {
        assert_eq!(clamp_render_scale(4096, 4096, 16), Some(1));
        assert_eq!(clamp_render_scale(2048, 2048, 16), Some(2));
        assert_eq!(clamp_render_scale(4097, 4096, 1), None);

        let buf = PixelBuffer::new(4096, 4096);
        let png = render_preview_png(&buf, Rect2i::new(0, 0, 4096, 4096), 16);
        assert!(png.is_some());

        let big_buf = PixelBuffer::new(4097, 4096);
        assert!(render_preview_png(&big_buf, Rect2i::new(0, 0, 4097, 4096), 1).is_none());
    }

    #[test]
    fn draw_text_rejects_oversized_bytes_and_lines() {
        let mut store = make_store(16, 16);

        let too_long = "a".repeat(MAX_TEXT_BYTES + 1);
        let (res_bytes, mut_bytes) = call(
            &mut store,
            "draw_text",
            json!({ "text": too_long, "x": 0, "y": 0 }),
        );
        assert!(res_bytes.is_error);
        assert!(!mut_bytes);

        let too_many_lines = "a\n".repeat(MAX_TEXT_LINES);
        let (res_lines, mut_lines) = call(
            &mut store,
            "draw_text",
            json!({ "text": too_many_lines, "x": 0, "y": 0 }),
        );
        assert!(res_lines.is_error);
        assert!(!mut_lines);
    }
}
