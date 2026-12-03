//! Layer & group management MCP tools (`layer_*`).

use serde_json::{json, Value};

use crate::core::layer_commands::LayerStackController;
use crate::core::model::LayerId;
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{blend_mode_name, parse_blend_mode, resolve_layer_id};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "layer_list",
            description: "List all layers and groups in the active project from bottom to top.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "layer_create",
            description: "Create a new empty pixel layer and make it active.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Layer name (default: 'Layer')." },
                    "activate": { "type": "boolean", "description": "Make the new layer active (default: true)." }
                }
            }),
        },
        ToolDef {
            name: "layer_delete",
            description: "Delete a layer by layer_id or layer_name (cannot delete the last remaining layer).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "layer_rename",
            description: "Rename a layer.",
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "name": { "type": "string", "description": "New display name." }
                }
            }),
        },
        ToolDef {
            name: "layer_set_active",
            description: "Select a layer as the active drawing layer.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "layer_set_props",
            description: "Update layer properties: visible, opacity (0.0..1.0), blend_mode, locked.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "visible": { "type": "boolean" },
                    "opacity": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "blend_mode": { "type": "string" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        ToolDef {
            name: "layer_reorder",
            description: "Move a layer to a new bottom-to-top index.",
            input_schema: json!({
                "type": "object",
                "required": ["new_index"],
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "new_index": { "type": "integer", "minimum": 0 }
                }
            }),
        },
        ToolDef {
            name: "layer_duplicate",
            description: "Duplicate a layer (including its pixel contents) and optionally rename the copy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" },
                    "name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "layer_merge_down",
            description: "Merge a layer down into the layer immediately below it (undoable).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer" },
                    "layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "layer_create_group",
            description: "Create a layer group wrapping one or more existing layer IDs (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["name", "layer_ids"],
                "properties": {
                    "name": { "type": "string" },
                    "layer_ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1 }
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
        "layer_list" => {
            let proj = store.current();
            let active = proj.layers.active_layer_id().as_u64();
            let list: Vec<Value> = proj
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
                        "active": l.id.as_u64() == active
                    })
                })
                .collect();
            Some((ToolCallResult::json(&json!({ "layers": list })), false))
        }
        "layer_create" => {
            let proj = store.current_mut();
            let lname = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Layer");
            let activate = args
                .get("activate")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let id = proj.layers.add_layer(lname);
            if activate {
                proj.layers.set_active(id);
            }
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "id": id.as_u64(),
                    "name": lname,
                    "active": proj.layers.active_layer_id().as_u64() == id.as_u64()
                })),
                true,
            ))
        }
        "layer_delete" => {
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            if proj.layers.len() <= 1 {
                return Some((
                    ToolCallResult::error("cannot delete the last remaining layer"),
                    false,
                ));
            }
            if proj.layers.remove_layer(id).is_some() {
                proj.mark_dirty();
                Some((
                    ToolCallResult::json(&json!({
                        "deleted": id.as_u64(),
                        "active_layer_id": proj.layers.active_layer_id().as_u64()
                    })),
                    true,
                ))
            } else {
                Some((ToolCallResult::error("failed to delete layer"), false))
            }
        }
        "layer_rename" => {
            let Some(new_name) = args.get("name").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("name is required"), false));
            };
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let ok = proj.layers.set_name(id, new_name);
            if ok {
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({ "id": id.as_u64(), "name": new_name, "changed": ok })),
                ok,
            ))
        }
        "layer_set_active" => {
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let ok = proj.layers.set_active(id);
            Some((
                ToolCallResult::json(&json!({ "active_layer_id": proj.layers.active_layer_id().as_u64(), "changed": ok })),
                ok,
            ))
        }
        "layer_set_props" => {
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let mut changed = false;
            if let Some(vis) = args.get("visible").and_then(|v| v.as_bool()) {
                changed |= proj.layers.set_visible(id, vis);
            }
            if let Some(op) = args.get("opacity").and_then(|v| v.as_f64()) {
                changed |= proj.layers.set_opacity(id, (op as f32).clamp(0.0, 1.0));
            }
            if let Some(bm_str) = args.get("blend_mode").and_then(|v| v.as_str()) {
                match parse_blend_mode(bm_str) {
                    Ok(bm) => changed |= proj.layers.set_blend(id, bm),
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                }
            }
            if let Some(locked) = args.get("locked").and_then(|v| v.as_bool()) {
                if let Some(layer) = proj.layers.layer_mut(id) {
                    if layer.locked != locked {
                        layer.locked = locked;
                        changed = true;
                    }
                }
            }
            if changed {
                proj.mark_dirty();
            }
            let l = proj.layers.layer(id).unwrap();
            Some((
                ToolCallResult::json(&json!({
                    "id": id.as_u64(),
                    "visible": l.visible,
                    "opacity": l.opacity,
                    "blend_mode": blend_mode_name(l.blend),
                    "locked": l.locked,
                    "changed": changed
                })),
                changed,
            ))
        }
        "layer_reorder" => {
            let Some(new_idx) = args.get("new_index").and_then(|v| v.as_u64()) else {
                return Some((ToolCallResult::error("new_index is required"), false));
            };
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let ok = proj.layers.reorder(id, new_idx as usize);
            if ok {
                proj.mark_dirty();
            }
            Some((
                ToolCallResult::json(&json!({ "id": id.as_u64(), "new_index": new_idx, "changed": ok })),
                ok,
            ))
        }
        "layer_duplicate" => {
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let (orig_name, copy_buf, vis, op, bm) = {
                let Some(l) = proj.layers.layer(id) else {
                    return Some((ToolCallResult::error("layer not found"), false));
                };
                if l.is_group {
                    return Some((ToolCallResult::error("cannot duplicate a group layer directly"), false));
                }
                (
                    l.name.clone(),
                    l.buffer.duplicate(),
                    l.visible,
                    l.opacity,
                    l.blend,
                )
            };
            let new_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{orig_name} copy"));
            let new_id = proj.layers.add_layer(&new_name);
            if let Some(nl) = proj.layers.layer_mut(new_id) {
                nl.buffer.copy_from(&copy_buf);
            }
            proj.layers.set_visible(new_id, vis);
            proj.layers.set_opacity(new_id, op);
            proj.layers.set_blend(new_id, bm);
            proj.layers.set_active(new_id);
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "id": new_id.as_u64(),
                    "name": new_name
                })),
                true,
            ))
        }
        "layer_merge_down" => {
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let ok = LayerStackController::new(&mut proj.undo).merge_down(&mut proj.layers, id);
            if ok {
                proj.mark_dirty();
                Some((
                    ToolCallResult::json(&json!({
                        "merged": true,
                        "active_layer_id": proj.layers.active_layer_id().as_u64()
                    })),
                    true,
                ))
            } else {
                Some((
                    ToolCallResult::error("cannot merge down (layer is at bottom, group, or locked)"),
                    false,
                ))
            }
        }
        "layer_create_group" => {
            let Some(gname) = args.get("name").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("name is required"), false));
            };
            let Some(ids_val) = args.get("layer_ids").and_then(|v| v.as_array()) else {
                return Some((ToolCallResult::error("layer_ids array is required"), false));
            };
            let ids: Vec<LayerId> = ids_val
                .iter()
                .filter_map(|v| v.as_u64().map(LayerId::new))
                .collect();
            if ids.is_empty() {
                return Some((ToolCallResult::error("layer_ids must not be empty"), false));
            }
            let proj = store.current_mut();
            match LayerStackController::new(&mut proj.undo)
                .create_group_around(&mut proj.layers, &ids, gname)
            {
                Some(gid) => {
                    proj.mark_dirty();
                    Some((
                        ToolCallResult::json(&json!({
                            "group_id": gid.as_u64(),
                            "name": gname
                        })),
                        true,
                    ))
                }
                None => Some((
                    ToolCallResult::error("failed to create group around given layer_ids"),
                    false,
                )),
            }
        }
        _ => None,
    }
}
