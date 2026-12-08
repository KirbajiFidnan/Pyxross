//! Import, Export, and Image-to-Pixel MCP tools (`import_*`, `export_*`, `img2pixel_convert`).

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::core::aseprite::{build_aseprite_import, export_aseprite_bytes, parse_aseprite_bytes, AsepriteLayoutMode};
use crate::core::img2pixel::{process_image_to_pixel, Img2PixelParams};
use crate::core::math::Rect2i;
use crate::core::model::frame::Frame;
use crate::core::model::region::Region;
use crate::core::model::AnimationSet;
use crate::core::palette::Palette;
use crate::core::png_codec::encode_png;
use crate::core::pyxel::{export_pyxel_bytes, import_pyxel_bytes};
use crate::core::tilemap::TileSize;
use crate::io::{self, GifFrameInput};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{
    parse_optional_rect, project_summary_json, resolve_layer_id, sync_animation_controller,
};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "import_png",
            description: "Import a PNG image from disk into a new project tab (or onto the active layer at x, y if `into_active_layer=true`). For a new project, defaults tile_size to the full image size (1x1 region) unless tile_width/tile_height or cols/rows are specified. Optionally auto-creates a region-aligned animation.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "into_active_layer": { "type": "boolean", "description": "If true, paste onto active layer at (x, y) instead of opening a new project (default: false)." },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Region/frame width in pixels (new project mode)." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Region/frame height in pixels (new project mode)." },
                    "cols": { "type": "integer", "minimum": 1, "maximum": 1024, "description": "Region grid columns to divide image width by if tile_width is omitted." },
                    "rows": { "type": "integer", "minimum": 1, "maximum": 1024, "description": "Region grid rows to divide image height by if tile_height is omitted." },
                    "create_animation": { "type": "boolean", "description": "If true, create a region-aligned animation across grid cells (default: false)." },
                    "animation_name": { "type": "string", "description": "Name for the created animation (default: 'Animation 1')." },
                    "delay_ms": { "type": "integer", "minimum": 10, "description": "Per-frame delay in ms when create_animation=true (default: 100)." },
                    "skip_empty_regions": { "type": "boolean", "description": "Skip fully transparent region cells when create_animation=true (default: true)." }
                }
            }),
        },
        ToolDef {
            name: "import_pyxel",
            description: "Import a Pyxel Edit (.pyxel) file from disk into a new project tab.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "import_aseprite",
            description: "Import an Aseprite (.ase/.aseprite) file from disk into a new project tab.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "export_png",
            description: "Export the composite canvas (or a single layer or sub-rectangle) to a PNG file on disk.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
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
                    }
                }
            }),
        },
        ToolDef {
            name: "export_gif",
            description: "Export the active (or indexed) animation sequence to an animated GIF file on disk.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "animation_index": { "type": "integer", "minimum": 0 }
                }
            }),
        },
        ToolDef {
            name: "export_spritesheet",
            description: "Export the full composite canvas as a PNG sprite sheet plus an optional companion JSON metadata file.",
            input_schema: json!({
                "type": "object",
                "required": ["png_path"],
                "properties": {
                    "png_path": { "type": "string" },
                    "json_path": { "type": "string", "description": "Optional path for sprite-sheet JSON metadata." }
                }
            }),
        },
        ToolDef {
            name: "export_pyxel",
            description: "Export the active project as a Pyxel Edit (.pyxel) file.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "export_aseprite",
            description: "Export the active project as an Aseprite (.aseprite) file.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "unified_frames": { "type": "boolean", "description": "Default: false." }
                }
            }),
        },
        ToolDef {
            name: "img2pixel_convert",
            description: "Convert an external image file (PNG/JPG/etc.) into pixel art using Pyxross's Image-to-Pixel pipeline and open it as a new project tab. Optionally load a saved Image-to-Pixel preset JSON via `preset_path`.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Input image file path." },
                    "preset_path": { "type": "string", "description": "Optional path to a saved Image-to-Pixel preset .json file (loads contrast, gamma, hue_shift, dither_mode, kmeans_colors, target size, etc.)." },
                    "target_width": { "type": "integer", "minimum": 1, "maximum": 1024 },
                    "target_height": { "type": "integer", "minimum": 1, "maximum": 1024 },
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Optional region/frame width (defaults to output image width)." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Optional region/frame height (defaults to output image height)." },
                    "kmeans_colors": { "type": "integer", "minimum": 2, "maximum": 256 },
                    "dither_amount": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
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
        "import_png" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let path = PathBuf::from(path_str);
            let img = match io::read_png_file(&path) {
                Ok(i) => i,
                Err(e) => return Some((ToolCallResult::error(format!("read PNG failed: {e}")), false)),
            };
            let into_active = args
                .get("into_active_layer")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if into_active {
                let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let proj = store.current_mut();
                let (cw, ch) = proj.layers.canvas_size();
                let mut warnings = Vec::new();
                if x < 0
                    || y < 0
                    || x + img.width as i32 > cw as i32
                    || y + img.height as i32 > ch as i32
                {
                    warnings.push(format!(
                        "imported image ({}x{}) at ({x}, {y}) exceeds canvas bounds ({cw}x{ch}) and was clipped",
                        img.width, img.height
                    ));
                }
                let lid = proj.layers.active_layer_id();
                let region = Rect2i::new(x, y, img.width as i32, img.height as i32);
                match crate::mcp::tools::edit_layer_region_undoable(
                    proj,
                    lid,
                    region,
                    "MCP Import PNG",
                    |buf| {
                        let _ = buf.blit_region_over(region, &img.rgba);
                    },
                ) {
                    Ok(changed) => Some((
                        ToolCallResult::json(&json!({
                            "imported": true,
                            "width": img.width,
                            "height": img.height,
                            "changed": changed,
                            "warnings": warnings
                        })),
                        changed,
                    )),
                    Err(e) => Some((ToolCallResult::error(e), false)),
                }
            } else {
                let pname = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported")
                    .to_owned();
                let req_tw = args.get("tile_width").and_then(|v| v.as_u64());
                let req_th = args.get("tile_height").and_then(|v| v.as_u64());
                let req_cols = args.get("cols").and_then(|v| v.as_u64());
                let req_rows = args.get("rows").and_then(|v| v.as_u64());
                let (tw, th) = if req_tw.is_some() || req_th.is_some() {
                    (
                        req_tw.unwrap_or(img.width.max(1) as u64).max(1) as u32,
                        req_th.unwrap_or(img.height.max(1) as u64).max(1) as u32,
                    )
                } else if req_cols.is_some() || req_rows.is_some() {
                    let c = req_cols.unwrap_or(1).max(1) as usize;
                    let r = req_rows.unwrap_or(1).max(1) as usize;
                    (
                        (img.width / c).max(1) as u32,
                        (img.height / r).max(1) as u32,
                    )
                } else {
                    (img.width.max(1) as u32, img.height.max(1) as u32)
                };
                let tile_size = TileSize::new(tw, th);
                let create_anim = args
                    .get("create_animation")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let skip_empty = args
                    .get("skip_empty_regions")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let delay_ms = args
                    .get("delay_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(100)
                    .max(10) as u32;
                let anim_name = args
                    .get("animation_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Animation 1");

                let _ = store.new_project(pname, img.width, img.height);
                let proj = store.current_mut();
                proj.tile_size = tile_size;
                let lid = proj.layers.active_layer_id();
                if let Some(layer) = proj.layers.layer_mut(lid) {
                    let rect = Rect2i::new(0, 0, img.width as i32, img.height as i32);
                    let _ = layer.buffer.blit_region(rect, &img.rgba);
                }

                proj.animations = AnimationSet::new();
                if create_anim {
                    let seq = proj.animations.active_mut();
                    seq.set_name(anim_name);
                    seq.set_looping(true);
                    let tw_u = tile_size.w as usize;
                    let th_u = tile_size.h as usize;
                    let grid_cols = img.width / tw_u;
                    let grid_rows = img.height / th_u;
                    let mut frame_idx = 0usize;
                    for row in 0..grid_rows {
                        for col in 0..grid_cols {
                            let rx = col * tw_u;
                            let ry = row * th_u;
                            if skip_empty {
                                let mut has_pixel = false;
                                'scan: for py in ry..(ry + th_u) {
                                    for px in rx..(rx + tw_u) {
                                        let a = img.rgba[(py * img.width + px) * 4 + 3];
                                        if a > 0 {
                                            has_pixel = true;
                                            break 'scan;
                                        }
                                    }
                                }
                                if !has_pixel {
                                    continue;
                                }
                            }
                            let r = Rect2i::new(rx as i32, ry as i32, tw_u as i32, th_u as i32);
                            seq.push(Frame::new(
                                Region::new(r, format!("Frame {frame_idx}")),
                                delay_ms,
                            ));
                            frame_idx += 1;
                        }
                    }
                }
                sync_animation_controller(proj);
                proj.mark_dirty();

                let mut warnings = Vec::new();
                if img.width % (tile_size.w as usize) != 0
                    || img.height % (tile_size.h as usize) != 0
                {
                    warnings.push(format!(
                        "imported image ({}x{}) is not an exact multiple of tile_size ({}x{})",
                        img.width, img.height, tile_size.w, tile_size.h
                    ));
                }
                let mut summary = project_summary_json(store.current());
                if let Some(obj) = summary.as_object_mut() {
                    obj.insert("warnings".to_owned(), json!(warnings));
                }
                Some((ToolCallResult::json(&summary), true))
            }
        }
        "import_pyxel" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let path = PathBuf::from(path_str);
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(format!("read failed: {e}")), false)),
            };
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Imported");
            match import_pyxel_bytes(&bytes, stem) {
                Ok(imp) => {
                    let _ = store.new_project(stem, imp.width, imp.height);
                    let proj = store.current_mut();
                    proj.tile_size = imp.tile_size;
                    proj.layers = imp.layers;
                    proj.tile_palette = imp.tile_palette;
                    proj.animations = imp.animations;
                    sync_animation_controller(proj);
                    if let Some(pal) = imp.palette {
                        if proj.palettes.is_empty() {
                            proj.palettes.push(pal);
                            proj.active_palette = 0;
                        } else {
                            let idx = proj.active_palette.min(proj.palettes.len() - 1);
                            proj.palettes[idx] = pal;
                        }
                    }
                    proj.mark_dirty();
                    Some((
                        ToolCallResult::json(&project_summary_json(store.current())),
                        true,
                    ))
                }
                Err(e) => Some((ToolCallResult::error(format!("import .pyxel failed: {e}")), false)),
            }
        }
        "import_aseprite" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let path = PathBuf::from(path_str);
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(format!("read failed: {e}")), false)),
            };
            let parsed = match parse_aseprite_bytes(&bytes) {
                Ok(p) => p,
                Err(e) => return Some((ToolCallResult::error(format!("parse .aseprite failed: {e}")), false)),
            };
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Imported");
            match build_aseprite_import(&parsed, stem, AsepriteLayoutMode::SingleRow) {
                Ok(imp) => {
                    let _ = store.new_project(stem, imp.width, imp.height);
                    let proj = store.current_mut();
                    proj.tile_size = crate::core::tilemap::TileSize::new(imp.frame_w.max(1), imp.frame_h.max(1));
                    proj.layers = imp.layers;
                    proj.animations = imp.animations;
                    sync_animation_controller(proj);
                    if let Some(pal) = imp.palette {
                        if proj.palettes.is_empty() {
                            proj.palettes.push(pal);
                            proj.active_palette = 0;
                        } else {
                            let idx = proj.active_palette.min(proj.palettes.len() - 1);
                            proj.palettes[idx] = pal;
                        }
                    }
                    proj.mark_dirty();
                    Some((
                        ToolCallResult::json(&project_summary_json(store.current())),
                        true,
                    ))
                }
                Err(e) => Some((ToolCallResult::error(format!("build aseprite import failed: {e}")), false)),
            }
        }
        "export_png" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let proj = store.current();
            let (cw, ch) = proj.layers.canvas_size();
            let rect = match parse_optional_rect(args, "rect", cw, ch) {
                Ok(r) => r,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let buf = if args.get("layer_id").is_some() || args.get("layer_name").is_some() {
                let lid = match resolve_layer_id(proj, args) {
                    Ok(id) => id,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                };
                proj.layers.layer(lid).unwrap().buffer.duplicate()
            } else {
                proj.layers.composite_layers(&proj.tile_palette)
            };
            let Some(rgba) = buf.export_region(rect, None) else {
                return Some((ToolCallResult::error("failed to export region"), false));
            };
            let png_bytes = match encode_png(rect.w as usize, rect.h as usize, &rgba) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(format!("PNG encode failed: {e}")), false)),
            };
            let out_path = PathBuf::from(path_str);
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            match std::fs::write(&out_path, &png_bytes) {
                Ok(()) => Some((
                    ToolCallResult::json(&json!({
                        "exported": true,
                        "path": path_str,
                        "width": rect.w,
                        "height": rect.h,
                        "bytes": png_bytes.len()
                    })),
                    false,
                )),
                Err(e) => Some((ToolCallResult::error(format!("write failed: {e}")), false)),
            }
        }
        "export_gif" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let proj = store.current();
            let anim_idx = args
                .get("animation_index")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize)
                .unwrap_or_else(|| proj.animations.active());
            let Some(seq) = proj.animations.get(anim_idx) else {
                return Some((ToolCallResult::error("animation_index out of range"), false));
            };
            if seq.is_empty() {
                return Some((ToolCallResult::error("animation has no frames"), false));
            }
            let comp = proj.layers.composite_layers(&proj.tile_palette);
            let mut frames = Vec::with_capacity(seq.len());
            for (fi, frame) in seq.iter().enumerate() {
                let Some(rgba) = comp.export_region(frame.region.rect, None) else {
                    return Some((
                        ToolCallResult::error(format!("frame {fi} region out of canvas bounds")),
                        false,
                    ));
                };
                frames.push(GifFrameInput {
                    width: frame.region.rect.w as usize,
                    height: frame.region.rect.h as usize,
                    rgba,
                    delay_ms: seq.effective_delay_ms(fi),
                });
            }
            let gif_bytes = match io::encode_gif(&frames) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(format!("GIF encode failed: {e:?}")), false)),
            };
            let out_path = PathBuf::from(path_str);
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            match std::fs::write(&out_path, &gif_bytes) {
                Ok(()) => Some((
                    ToolCallResult::json(&json!({
                        "exported": true,
                        "path": path_str,
                        "frame_count": frames.len(),
                        "bytes": gif_bytes.len()
                    })),
                    false,
                )),
                Err(e) => Some((ToolCallResult::error(format!("write failed: {e}")), false)),
            }
        }
        "export_spritesheet" => {
            let Some(png_path) = args.get("png_path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("png_path is required"), false));
            };
            let proj = store.current();
            let comp = proj.layers.composite_layers(&proj.tile_palette);
            let png_bytes = match encode_png(comp.width(), comp.height(), comp.as_bytes()) {
                Ok(b) => b,
                Err(e) => return Some((ToolCallResult::error(format!("PNG encode failed: {e}")), false)),
            };
            if let Some(parent) = PathBuf::from(png_path).parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            if let Err(e) = std::fs::write(png_path, &png_bytes) {
                return Some((ToolCallResult::error(format!("write PNG failed: {e}")), false));
            }
            let mut meta_written = false;
            if let Some(json_path) = args.get("json_path").and_then(|v| v.as_str()) {
                let doc = proj.to_document();
                match io::sprite_sheet_meta_json(&doc) {
                    Ok(meta) => {
                        if let Err(e) = std::fs::write(json_path, &meta) {
                            return Some((ToolCallResult::error(format!("write JSON failed: {e}")), false));
                        }
                        meta_written = true;
                    }
                    Err(e) => return Some((ToolCallResult::error(format!("meta JSON failed: {e}")), false)),
                }
            }
            Some((
                ToolCallResult::json(&json!({
                    "exported": true,
                    "png_path": png_path,
                    "meta_written": meta_written,
                    "width": comp.width(),
                    "height": comp.height()
                })),
                false,
            ))
        }
        "export_pyxel" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let proj = store.current();
            let pal = proj.palettes.get(proj.active_palette);
            match export_pyxel_bytes(
                &proj.name,
                proj.tile_size,
                &proj.layers,
                &proj.tile_palette,
                &proj.animations,
                pal,
            ) {
                Ok(bytes) => match std::fs::write(path_str, &bytes) {
                    Ok(()) => Some((
                        ToolCallResult::json(&json!({
                            "exported": true,
                            "path": path_str,
                            "bytes": bytes.len()
                        })),
                        false,
                    )),
                    Err(e) => Some((ToolCallResult::error(format!("write failed: {e}")), false)),
                },
                Err(e) => Some((ToolCallResult::error(format!("export .pyxel failed: {e}")), false)),
            }
        }
        "export_aseprite" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let unified = args
                .get("unified_frames")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let proj = store.current();
            let pal = proj.palettes.get(proj.active_palette);
            match export_aseprite_bytes(
                &proj.layers,
                &proj.tile_palette,
                &proj.animations,
                pal,
                proj.tile_size,
                unified,
            ) {
                Ok(bytes) => match std::fs::write(path_str, &bytes) {
                    Ok(()) => Some((
                        ToolCallResult::json(&json!({
                            "exported": true,
                            "path": path_str,
                            "bytes": bytes.len()
                        })),
                        false,
                    )),
                    Err(e) => Some((ToolCallResult::error(format!("write failed: {e}")), false)),
                },
                Err(e) => Some((ToolCallResult::error(format!("export .aseprite failed: {e}")), false)),
            }
        }
        "img2pixel_convert" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let path = PathBuf::from(path_str);
            let dyn_img = match image::open(&path) {
                Ok(i) => i.to_rgba8(),
                Err(e) => return Some((ToolCallResult::error(format!("open image failed: {e}")), false)),
            };
            let (sw, sh) = (dyn_img.width(), dyn_img.height());
            let mut params = if let Some(preset_str) = args.get("preset_path").and_then(|v| v.as_str()) {
                let raw = match std::fs::read_to_string(preset_str) {
                    Ok(s) => s,
                    Err(e) => {
                        return Some((
                            ToolCallResult::error(format!("read preset_path failed: {e}")),
                            false,
                        ))
                    }
                };
                match Img2PixelParams::from_json(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        return Some((
                            ToolCallResult::error(format!("parse preset JSON failed: {e}")),
                            false,
                        ))
                    }
                }
            } else {
                Img2PixelParams::for_source(sw, sh)
            };
            if let Some(tw) = args.get("target_width").and_then(|v| v.as_u64()) {
                params.target_width = tw.clamp(1, 1024) as u32;
            }
            if let Some(th) = args.get("target_height").and_then(|v| v.as_u64()) {
                params.target_height = th.clamp(1, 1024) as u32;
            }
            if let Some(kc) = args.get("kmeans_colors").and_then(|v| v.as_u64()) {
                params.kmeans_colors = kc.clamp(2, 256) as usize;
            }
            if let Some(da) = args.get("dither_amount").and_then(|v| v.as_f64()) {
                params.dither_amount = (da as f32).clamp(0.0, 1.0);
            }
            let proj_pal: Vec<[u8; 4]> = store
                .active_id()
                .and_then(|id| store.session(id))
                .and_then(|s| s.palettes.get(s.active_palette))
                .map(|p| p.entries().to_vec())
                .unwrap_or_default();
            let out = process_image_to_pixel(sw, sh, dyn_img.as_raw(), &proj_pal, &params);
            let pname = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("PixelArt")
                .to_owned();
            let _ = store.new_project(pname, out.width as usize, out.height as usize);
            let proj = store.current_mut();
            let tw = args
                .get("tile_width")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .unwrap_or_else(|| out.width.max(1));
            let th = args
                .get("tile_height")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .unwrap_or_else(|| out.height.max(1));
            proj.tile_size = TileSize::new(tw.max(1), th.max(1));
            proj.animations = AnimationSet::new();
            sync_animation_controller(proj);
            let lid = proj.layers.active_layer_id();
            if let Some(layer) = proj.layers.layer_mut(lid) {
                let rect = Rect2i::new(0, 0, out.width as i32, out.height as i32);
                let _ = layer.buffer.blit_region(rect, &out.rgba);
            }
            if let Some(pal_colors) = out.extracted_palette {
                if let Ok(pal) = Palette::new("Extracted", pal_colors) {
                    if proj.palettes.is_empty() {
                        proj.palettes.push(pal);
                        proj.active_palette = 0;
                    } else {
                        let idx = proj.active_palette.min(proj.palettes.len() - 1);
                        proj.palettes[idx] = pal;
                    }
                }
            }
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&project_summary_json(store.current())),
                true,
            ))
        }
        _ => None,
    }
}
