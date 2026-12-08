//! MCP tools for project & workspace management (`project_*`, `canvas_resize`).

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::core::model::AnimationSet;
use crate::core::tilemap::TileSize;
use crate::io;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{project_summary_json, region_grid_json, sync_animation_controller};
use crate::ui::project::{CloseProject, ProjectId, ProjectStore};

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "project_list",
            description: "List all currently open project tabs in Pyxross Workshop.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "project_get_info",
            description: "Return full live state of the active project (canvas size, layers, animations, tile palette, palette colors, active tool, selection, undo stack, camera).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer", "description": "Optional project id; defaults to active project." }
                }
            }),
        },
        ToolDef {
            name: "project_new",
            description: "Create and activate a new pixel-art project tab with specified canvas dimensions and region/frame tile size. Always set tile_width and tile_height equal to one sprite/frame cell.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Project display name (default: 'Untitled')." },
                    "width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Canvas width in pixels (default: 64)." },
                    "height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Canvas height in pixels (default: 64)." },
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Region / frame cell width in pixels (default: 16). Each tile cell represents one sprite region or animation frame." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Region / frame cell height in pixels (default: 16). Each tile cell represents one sprite region or animation frame." },
                    "create_default_animation": { "type": "boolean", "description": "If true, populate a default 4-frame 'Animation 1' from top-left regions (default: false — starts with an empty animation sequence)." }
                }
            }),
        },
        ToolDef {
            name: "project_set_tile_size",
            description: "Update the active project's region/frame tile_size (tile_width x tile_height), resizing any layer tilemaps to match and returning the new region_grid and any alignment warnings.",
            input_schema: json!({
                "type": "object",
                "required": ["tile_width", "tile_height"],
                "properties": {
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "New region / frame cell width in pixels." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "New region / frame cell height in pixels." }
                }
            }),
        },
        ToolDef {
            name: "project_open",
            description: "Open an existing .pyxross project from disk into a new tab (or focus it if already open).",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Filesystem path to the .pyxross file or directory." }
                }
            }),
        },
        ToolDef {
            name: "project_save",
            description: "Save the active project to its current path, or to a specified path (.pyxross).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional target path (.pyxross). Required if the project has never been saved." }
                }
            }),
        },
        ToolDef {
            name: "project_switch",
            description: "Switch the active project tab by project_id.",
            input_schema: json!({
                "type": "object",
                "required": ["project_id"],
                "properties": {
                    "project_id": { "type": "integer" }
                }
            }),
        },
        ToolDef {
            name: "project_close",
            description: "Close an open project tab by project_id (defaults to active project). Set force=true to close even if modified.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer" },
                    "force": { "type": "boolean", "description": "Discard unsaved changes if true (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "canvas_resize",
            description: "Resize the active project's canvas in pixels, optionally offsetting existing pixels and/or updating tile_width / tile_height atomically.",
            input_schema: json!({
                "type": "object",
                "required": ["width", "height"],
                "properties": {
                    "width": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "height": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "offset_x": { "type": "integer", "description": "Horizontal pixel offset for existing content (default: 0)." },
                    "offset_y": { "type": "integer", "description": "Vertical pixel offset for existing content (default: 0)." },
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Optional: atomically update region/frame tile_width." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Optional: atomically update region/frame tile_height." }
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
        "project_list" => {
            let tabs: Vec<Value> = store
                .tabs()
                .into_iter()
                .map(|t| {
                    let path = store
                        .session(t.id)
                        .and_then(|s| s.path.as_ref())
                        .map(|p| p.to_string_lossy().into_owned());
                    let size = store
                        .session(t.id)
                        .map(|s| s.layers.canvas_size())
                        .unwrap_or((0, 0));
                    json!({
                        "id": t.id.raw(),
                        "name": t.name,
                        "active": t.active,
                        "dirty": t.dirty,
                        "path": path,
                        "width": size.0,
                        "height": size.1
                    })
                })
                .collect();
            Some((ToolCallResult::json(&json!({ "projects": tabs })), false))
        }
        "project_get_info" => {
            let session = if let Some(pid) = args.get("project_id").and_then(|v| v.as_u64()) {
                match store.session(ProjectId::new(pid)) {
                    Some(s) => s,
                    None => {
                        return Some((
                            ToolCallResult::error(format!("project_id {pid} not found")),
                            false,
                        ))
                    }
                }
            } else {
                store.current()
            };
            Some((ToolCallResult::json(&project_summary_json(session)), false))
        }
        "project_new" => {
            let proj_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Untitled")
                .to_owned();
            let width = args.get("width").and_then(|v| v.as_u64()).unwrap_or(64) as usize;
            let height = args.get("height").and_then(|v| v.as_u64()).unwrap_or(64) as usize;
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return Some((
                    ToolCallResult::error("canvas dimensions must be in 1..=4096"),
                    false,
                ));
            }
            let tw = args.get("tile_width").and_then(|v| v.as_u64()).unwrap_or(16) as u32;
            let th = args.get("tile_height").and_then(|v| v.as_u64()).unwrap_or(16) as u32;
            let create_default_anim = args
                .get("create_default_animation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let _ = store.new_project(proj_name, width, height);
            let proj = store.current_mut();
            proj.tile_size = TileSize::new(tw.max(1), th.max(1));
            if create_default_anim {
                let (anims, ctrl) = crate::ui::project::default_animation_set_for_canvas(
                    width,
                    height,
                    proj.tile_size,
                );
                proj.animations = anims;
                proj.animation = ctrl;
            } else {
                proj.animations = AnimationSet::new();
                sync_animation_controller(proj);
            }
            Some((
                ToolCallResult::json(&project_summary_json(store.current())),
                true,
            ))
        }
        "project_set_tile_size" => {
            let Some(tw) = args.get("tile_width").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("tile_width is required"), false));
            };
            let Some(th) = args.get("tile_height").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("tile_height is required"), false));
            };
            if tw == 0 || th == 0 || tw > 4096 || th > 4096 {
                return Some((
                    ToolCallResult::error("tile_width and tile_height must be in 1..=4096"),
                    false,
                ));
            }
            let new_tile = TileSize::new(tw as u32, th as u32);
            let proj = store.current_mut();
            let (cw, ch) = proj.layers.canvas_size();
            proj.tile_size = new_tile;

            let tm_cols = (cw as u32).div_ceil(new_tile.w).max(1);
            let tm_rows = (ch as u32).div_ceil(new_tile.h).max(1);
            for layer in proj.layers.iter_mut() {
                if let Some(ref mut tm) = layer.tilemap {
                    tm.tile_size = new_tile;
                    tm.resize(tm_cols, tm_rows);
                }
                layer.tilemap_cache.borrow_mut().take();
            }

            let mut warnings = Vec::new();
            if cw % (new_tile.w as usize) != 0 || ch % (new_tile.h as usize) != 0 {
                warnings.push(format!(
                    "canvas ({cw}x{ch}) is not an exact multiple of tile_size ({}x{})",
                    new_tile.w, new_tile.h
                ));
            }
            let mismatched_tiles = proj
                .tile_palette
                .tiles
                .iter()
                .filter(|t| u32::from(t.w) != new_tile.w || u32::from(t.h) != new_tile.h)
                .count();
            if mismatched_tiles > 0 {
                warnings.push(format!(
                    "{mismatched_tiles} existing tile palette entries do not match new tile_size ({}x{})",
                    new_tile.w, new_tile.h
                ));
            }
            let mut mismatched_frames = 0usize;
            for seq in proj.animations.iter() {
                for f in seq.iter() {
                    let r = f.region.rect;
                    if r.w != new_tile.w as i32
                        || r.h != new_tile.h as i32
                        || r.x % (new_tile.w as i32) != 0
                        || r.y % (new_tile.h as i32) != 0
                    {
                        mismatched_frames += 1;
                    }
                }
            }
            if mismatched_frames > 0 {
                warnings.push(format!(
                    "{mismatched_frames} existing animation frame(s) do not align to new tile_size ({}x{})",
                    new_tile.w, new_tile.h
                ));
            }

            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "tile_size": { "width": new_tile.w, "height": new_tile.h },
                    "region_grid": region_grid_json(cw, ch, new_tile),
                    "warnings": warnings
                })),
                true,
            ))
        }
        "project_open" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("path is required"), false));
            };
            let path = PathBuf::from(path_str);
            if let Some(existing_id) = store.find_by_path(&path) {
                let _ = store.activate(existing_id);
                return Some((
                    ToolCallResult::json(&project_summary_json(store.current())),
                    true,
                ));
            }
            match io::load_document(&path) {
                Ok(doc) => {
                    let display_name = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Untitled")
                        .to_owned();
                    let _ = store.new_project(
                        display_name,
                        doc.canvas_width as usize,
                        doc.canvas_height as usize,
                    );
                    let proj = store.current_mut();
                    proj.load_document(&doc);
                    proj.path = Some(path);
                    proj.mark_saved();
                    Some((
                        ToolCallResult::json(&project_summary_json(store.current())),
                        true,
                    ))
                }
                Err(e) => Some((
                    ToolCallResult::error(format!("failed to open project: {e}")),
                    false,
                )),
            }
        }
        "project_save" => {
            let target_path = if let Some(p) = args.get("path").and_then(|v| v.as_str()) {
                PathBuf::from(p)
            } else if let Some(existing) = store.current().path.clone() {
                existing
            } else {
                return Some((
                    ToolCallResult::error("project has no path yet; provide 'path' argument"),
                    false,
                ));
            };
            let doc = store.current().to_document();
            let res = if target_path.is_dir() {
                io::save_document(&doc, &target_path)
            } else {
                io::save_document_file(&doc, &target_path)
            };
            match res {
                Ok(()) => {
                    let proj = store.current_mut();
                    proj.path = Some(target_path.clone());
                    proj.mark_saved();
                    Some((
                        ToolCallResult::json(&json!({
                            "saved": true,
                            "path": target_path.to_string_lossy()
                        })),
                        true,
                    ))
                }
                Err(e) => Some((
                    ToolCallResult::error(format!("failed to save project: {e}")),
                    false,
                )),
            }
        }
        "project_switch" => {
            let Some(pid) = args.get("project_id").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("project_id is required"), false));
            };
            match store.activate(ProjectId::new(pid)) {
                Ok(_) => Some((
                    ToolCallResult::json(&project_summary_json(store.current())),
                    true,
                )),
                Err(e) => Some((
                    ToolCallResult::error(format!("failed to switch project: {e:?}")),
                    false,
                )),
            }
        }
        "project_close" => {
            let target_id = args
                .get("project_id")
                .and_then(|v| v.as_u64())
                .map(ProjectId::new)
                .or_else(|| store.active_id());
            let Some(id) = target_id else {
                return Some((ToolCallResult::error("no project to close"), false));
            };
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            if !force && store.session(id).map(|s| s.modified).unwrap_or(false) {
                return Some((
                    ToolCallResult::error("project has unsaved changes; pass force=true to discard"),
                    false,
                ));
            }
            match store.close(id, CloseProject::Discard) {
                Ok(_) => {
                    if store.active_id().is_none() {
                        let _ = store.new_project("Untitled", 64, 64);
                    }
                    Some((
                        ToolCallResult::json(&json!({
                            "closed": id.raw(),
                            "active_project_id": store.active_id().map(|i| i.raw())
                        })),
                        true,
                    ))
                }
                Err(e) => Some((
                    ToolCallResult::error(format!("cannot close project: {e:?}")),
                    false,
                )),
            }
        }
        "canvas_resize" => {
            let Some(w) = args.get("width").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("width is required"), false));
            };
            let Some(h) = args.get("height").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("height is required"), false));
            };
            if w == 0 || h == 0 || w > 4096 || h > 4096 {
                return Some((
                    ToolCallResult::error("canvas dimensions must be in 1..=4096"),
                    false,
                ));
            }
            let ox = args.get("offset_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let oy = args.get("offset_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let req_tw = args.get("tile_width").and_then(|v| v.as_u64());
            let req_th = args.get("tile_height").and_then(|v| v.as_u64());
            if let Some(tw) = req_tw {
                if tw == 0 || tw > 4096 {
                    return Some((ToolCallResult::error("tile_width must be in 1..=4096"), false));
                }
            }
            if let Some(th) = req_th {
                if th == 0 || th > 4096 {
                    return Some((ToolCallResult::error("tile_height must be in 1..=4096"), false));
                }
            }
            let proj = store.current_mut();
            if ox == 0 && oy == 0 {
                proj.layers.resize_canvas(
                    w as usize,
                    h as usize,
                    crate::core::canvas_resize::Pivot::TopLeft,
                    false,
                );
            } else {
                proj.layers
                    .resize_canvas_with_offset(w as usize, h as usize, (ox, oy), (0, 0));
            }
            if req_tw.is_some() || req_th.is_some() {
                let new_tile = TileSize::new(
                    req_tw.map(|v| v as u32).unwrap_or(proj.tile_size.w),
                    req_th.map(|v| v as u32).unwrap_or(proj.tile_size.h),
                );
                proj.tile_size = new_tile;
                let tm_cols = (w as u32).div_ceil(new_tile.w).max(1);
                let tm_rows = (h as u32).div_ceil(new_tile.h).max(1);
                for layer in proj.layers.iter_mut() {
                    if let Some(ref mut tm) = layer.tilemap {
                        tm.tile_size = new_tile;
                        tm.resize(tm_cols, tm_rows);
                    }
                    layer.tilemap_cache.borrow_mut().take();
                }
            }
            let ts = proj.tile_size;
            let mut warnings = Vec::new();
            if (w as usize) % (ts.w.max(1) as usize) != 0 || (h as usize) % (ts.h.max(1) as usize) != 0 {
                warnings.push(format!(
                    "new canvas ({w}x{h}) is not an exact multiple of tile_size ({}x{})",
                    ts.w, ts.h
                ));
            }
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "resized": true,
                    "width": w,
                    "height": h,
                    "tile_size": { "width": ts.w, "height": ts.h },
                    "region_grid": region_grid_json(w as usize, h as usize, ts),
                    "warnings": warnings
                })),
                true,
            ))
        }
        _ => None,
    }
}
