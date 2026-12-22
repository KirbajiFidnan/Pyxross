//! Layer & group management MCP tools (`layer_*`).

use serde_json::{json, Value};

use crate::core::layer_commands::{
    LayerAddCommand, LayerProperty, LayerPropertyCommand, LayerStackController,
};
use crate::core::model::LayerId;
use crate::core::undo::{Command, CompositeCommand};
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
            let prev_active = proj.layers.active_layer_id();
            let Some(id) = LayerStackController::new(&mut proj.undo)
                .add_layer(&mut proj.layers, lname)
            else {
                return Some((ToolCallResult::error("failed to create layer"), false));
            };
            if activate {
                proj.layers.set_active(id);
            } else {
                proj.layers.set_active(prev_active);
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
            if LayerStackController::new(&mut proj.undo).remove_layer(&mut proj.layers, id) {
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
            let ok = LayerStackController::new(&mut proj.undo).set_name(
                &mut proj.layers,
                id,
                new_name.to_owned(),
            );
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
            let parsed_blend = match args.get("blend_mode").and_then(|v| v.as_str()) {
                Some(bm_str) => match parse_blend_mode(bm_str) {
                    Ok(bm) => Some(bm),
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                },
                None => None,
            };
            let proj = store.current_mut();
            let id = match resolve_layer_id(proj, args) {
                Ok(id) => id,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let Some((before_vis, before_op, before_bm, before_locked)) = proj
                .layers
                .layer(id)
                .map(|l| (l.visible, l.opacity, l.blend, l.locked))
            else {
                return Some((ToolCallResult::error("layer not found"), false));
            };

            let mut changed = false;
            let mut undo_cmds: Vec<Box<dyn Command>> = Vec::new();
            if let Some(vis) = args.get("visible").and_then(|v| v.as_bool()) {
                if proj.layers.set_visible(id, vis) {
                    changed = true;
                    undo_cmds.push(Box::new(LayerPropertyCommand::new(
                        id,
                        LayerProperty::Visible(before_vis),
                        LayerProperty::Visible(vis),
                    )));
                }
            }
            if let Some(op) = args.get("opacity").and_then(|v| v.as_f64()) {
                let clamped_op = (op as f32).clamp(0.0, 1.0);
                if proj.layers.set_opacity(id, clamped_op) {
                    changed = true;
                    let applied = proj
                        .layers
                        .layer(id)
                        .map(|l| l.opacity)
                        .unwrap_or(clamped_op);
                    undo_cmds.push(Box::new(LayerPropertyCommand::new(
                        id,
                        LayerProperty::Opacity(before_op),
                        LayerProperty::Opacity(applied),
                    )));
                }
            }
            if let Some(bm) = parsed_blend {
                if proj.layers.set_blend(id, bm) {
                    changed = true;
                    undo_cmds.push(Box::new(LayerPropertyCommand::new(
                        id,
                        LayerProperty::Blend(before_bm),
                        LayerProperty::Blend(bm),
                    )));
                }
            }
            if let Some(locked) = args.get("locked").and_then(|v| v.as_bool()) {
                if let Some(layer) = proj.layers.layer_mut(id) {
                    if layer.locked != locked {
                        layer.locked = locked;
                        changed = true;
                        undo_cmds.push(Box::new(LayerPropertyCommand::new(
                            id,
                            LayerProperty::Locked(before_locked),
                            LayerProperty::Locked(locked),
                        )));
                    }
                }
            }
            if undo_cmds.len() == 1 {
                proj.undo.push(undo_cmds.pop().unwrap());
            } else if undo_cmds.len() > 1 {
                let mut composite = CompositeCommand::new("Set Layer Properties");
                for cmd in undo_cmds {
                    composite.push(cmd);
                }
                proj.undo.push(Box::new(composite));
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
            let ok = LayerStackController::new(&mut proj.undo).move_layer(
                &mut proj.layers,
                id,
                new_idx as usize,
            );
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
            let insert_pos = proj.layers.len() - 1;
            let dup_layer_clone = proj
                .layers
                .layer(new_id)
                .expect("just-added duplicate layer must exist")
                .clone();
            proj.undo
                .push(Box::new(LayerAddCommand::new(dup_layer_clone, insert_pos)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::color::Color;
    use crate::core::model::BlendMode;
    use crate::core::undo::CommandContext;

    fn make_store() -> ProjectStore {
        let mut s = ProjectStore::default();
        let _ = s.new_project("LayerUndoTest", 16, 16);
        s
    }

    fn call_ok(store: &mut ProjectStore, name: &str, args: Value) -> Value {
        let (res, _) = handle(store, name, &args).expect("tool handled");
        assert!(!res.is_error, "tool {name} returned error: {:?}", res.to_value());
        let val = res.to_value();
        serde_json::from_str(val["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn undo(store: &mut ProjectStore) -> bool {
        let proj = store.current_mut();
        let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
        proj.undo.undo(&mut ctx)
    }

    fn redo(store: &mut ProjectStore) -> bool {
        let proj = store.current_mut();
        let mut ctx = CommandContext::new(&mut proj.layers, &mut proj.tile_palette);
        proj.undo.redo(&mut ctx)
    }

    #[test]
    fn layer_crud_and_props_are_all_undoable_and_redoable() {
        let mut store = make_store();
        let base_id = store.current().layers.active_layer_id().as_u64();

        // 1. layer_create (activate = false preserves active layer)
        let created_bg = call_ok(
            &mut store,
            "layer_create",
            json!({ "name": "Passive", "activate": false }),
        );
        assert_eq!(created_bg["active"], false);
        assert_eq!(store.current().layers.active_layer_id().as_u64(), base_id);
        assert_eq!(store.current().layers.len(), 2);
        assert!(undo(&mut store));
        assert_eq!(store.current().layers.len(), 1);
        assert!(redo(&mut store));
        assert_eq!(store.current().layers.len(), 2);

        // 2. layer_create (activate = true)
        let created = call_ok(&mut store, "layer_create", json!({ "name": "Armor" }));
        let armor_id = created["id"].as_u64().unwrap();
        assert_eq!(created["active"], true);
        assert_eq!(store.current().layers.len(), 3);

        // Paint a marker pixel onto Armor so duplicate & delete undo verify pixels too
        store
            .current_mut()
            .layers
            .layer_mut(LayerId::new(armor_id))
            .unwrap()
            .buffer
            .set_pixel(3, 4, Color::rgb(10, 200, 50));

        // 3. layer_rename -> undo -> redo
        call_ok(
            &mut store,
            "layer_rename",
            json!({ "layer_id": armor_id, "name": "PlateArmor" }),
        );
        assert_eq!(
            store.current().layers.layer(LayerId::new(armor_id)).unwrap().name,
            "PlateArmor"
        );
        assert!(undo(&mut store));
        assert_eq!(
            store.current().layers.layer(LayerId::new(armor_id)).unwrap().name,
            "Armor"
        );
        assert!(redo(&mut store));
        assert_eq!(
            store.current().layers.layer(LayerId::new(armor_id)).unwrap().name,
            "PlateArmor"
        );

        // 4. layer_set_props (multiple props including locked in a single undo step)
        call_ok(
            &mut store,
            "layer_set_props",
            json!({
                "layer_id": armor_id,
                "visible": false,
                "opacity": 0.5,
                "blend_mode": "multiply",
                "locked": true
            }),
        );
        {
            let l = store.current().layers.layer(LayerId::new(armor_id)).unwrap();
            assert!(!l.visible);
            assert!((l.opacity - 0.5).abs() < 1e-4);
            assert_eq!(l.blend, BlendMode::Multiply);
            assert!(l.locked);
        }
        assert!(undo(&mut store));
        {
            let l = store.current().layers.layer(LayerId::new(armor_id)).unwrap();
            assert!(l.visible);
            assert!((l.opacity - 1.0).abs() < 1e-4);
            assert_eq!(l.blend, BlendMode::Normal);
            assert!(!l.locked);
        }
        assert!(redo(&mut store));
        {
            let l = store.current().layers.layer(LayerId::new(armor_id)).unwrap();
            assert!(!l.visible);
            assert!((l.opacity - 0.5).abs() < 1e-4);
            assert_eq!(l.blend, BlendMode::Multiply);
            assert!(l.locked);
        }

        // Also test standalone locked toggle undo/redo
        call_ok(
            &mut store,
            "layer_set_props",
            json!({
                "layer_id": armor_id,
                "locked": false
            }),
        );
        assert!(!store.current().layers.layer(LayerId::new(armor_id)).unwrap().locked);
        assert!(undo(&mut store));
        assert!(store.current().layers.layer(LayerId::new(armor_id)).unwrap().locked);
        assert!(redo(&mut store));
        assert!(!store.current().layers.layer(LayerId::new(armor_id)).unwrap().locked);

        // 5. layer_reorder -> undo -> redo
        call_ok(
            &mut store,
            "layer_reorder",
            json!({ "layer_id": armor_id, "new_index": 0 }),
        );
        assert_eq!(store.current().layers.iter().next().unwrap().id.as_u64(), armor_id);
        assert!(undo(&mut store));
        assert_eq!(store.current().layers.iter().last().unwrap().id.as_u64(), armor_id);
        assert!(redo(&mut store));
        assert_eq!(store.current().layers.iter().next().unwrap().id.as_u64(), armor_id);

        // 6. layer_duplicate -> undo -> redo (restores duplicated pixels too!)
        let dup = call_ok(
            &mut store,
            "layer_duplicate",
            json!({ "layer_id": armor_id, "name": "PlateCopy" }),
        );
        let dup_id = dup["id"].as_u64().unwrap();
        assert_eq!(store.current().layers.len(), 4);
        assert_eq!(
            store
                .current()
                .layers
                .layer(LayerId::new(dup_id))
                .unwrap()
                .buffer
                .get_pixel(3, 4),
            Some(Color::rgb(10, 200, 50))
        );
        assert!(undo(&mut store));
        assert_eq!(store.current().layers.len(), 3);
        assert!(store.current().layers.layer(LayerId::new(dup_id)).is_none());
        assert!(redo(&mut store));
        assert_eq!(store.current().layers.len(), 4);
        assert_eq!(
            store
                .current()
                .layers
                .layer(LayerId::new(dup_id))
                .unwrap()
                .buffer
                .get_pixel(3, 4),
            Some(Color::rgb(10, 200, 50))
        );

        // 7. layer_delete -> undo -> redo
        call_ok(&mut store, "layer_delete", json!({ "layer_id": dup_id }));
        assert_eq!(store.current().layers.len(), 3);
        assert!(undo(&mut store));
        assert_eq!(store.current().layers.len(), 4);
        assert_eq!(
            store
                .current()
                .layers
                .layer(LayerId::new(dup_id))
                .unwrap()
                .buffer
                .get_pixel(3, 4),
            Some(Color::rgb(10, 200, 50))
        );
        assert!(redo(&mut store));
        assert_eq!(store.current().layers.len(), 3);
    }
}
