//! MCP tools for project & workspace management (`project_*`, `canvas_resize`).

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::core::tilemap::TileSize;
use crate::io;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::project_summary_json;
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
            description: "Create and activate a new pixel-art project tab with specified canvas dimensions and tile size.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Project display name (default: 'Untitled')." },
                    "width": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Canvas width in pixels (default: 64)." },
                    "height": { "type": "integer", "minimum": 1, "maximum": 4096, "description": "Canvas height in pixels (default: 64)." },
                    "tile_width": { "type": "integer", "minimum": 1, "maximum": 512, "description": "Tile grid width (default: 16)." },
                    "tile_height": { "type": "integer", "minimum": 1, "maximum": 512, "description": "Tile grid height (default: 16)." }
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
            description: "Resize the active project's canvas in pixels, optionally offsetting existing pixels.",
            input_schema: json!({
                "type": "object",
                "required": ["width", "height"],
                "properties": {
                    "width": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "height": { "type": "integer", "minimum": 1, "maximum": 4096 },
                    "offset_x": { "type": "integer", "description": "Horizontal pixel offset for existing content (default: 0)." },
                    "offset_y": { "type": "integer", "description": "Vertical pixel offset for existing content (default: 0)." }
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
            let _ = store.new_project(proj_name, width, height);
            let proj = store.current_mut();
            proj.tile_size = TileSize::new(tw.max(1), th.max(1));
            let (anims, ctrl) = crate::ui::project::default_animation_set_for_canvas(
                width,
                height,
                proj.tile_size,
            );
            proj.animations = anims;
            proj.animation = ctrl;
            Some((
                ToolCallResult::json(&project_summary_json(store.current())),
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
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "resized": true,
                    "width": w,
                    "height": h
                })),
                true,
            ))
        }
        _ => None,
    }
}
