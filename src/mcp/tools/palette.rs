//! Palette & active color MCP tools (`palette_*`, `color_set_active`).

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::core::color::Color;
use crate::core::palette::{builtin_palette, BuiltinPaletteKind, Palette};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{color_to_hex, parse_color, parse_region_or_rect, resolve_layer_id};
use crate::ui::project::ProjectStore;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "palette_get",
            description: "Get the active project palette's name and colors, plus current primary/secondary colors.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "palette_set_colors",
            description: "Replace the active palette's color list with a new list of hex colors.",
            input_schema: json!({
                "type": "object",
                "required": ["colors"],
                "properties": {
                    "name": { "type": "string" },
                    "colors": { "type": "array", "items": {} }
                }
            }),
        },
        ToolDef {
            name: "palette_add_color",
            description: "Append a color to the active palette.",
            input_schema: json!({
                "type": "object",
                "required": ["color"],
                "properties": { "color": {} }
            }),
        },
        ToolDef {
            name: "palette_remove_color",
            description: "Remove a color at `index` from the active palette.",
            input_schema: json!({
                "type": "object",
                "required": ["index"],
                "properties": { "index": { "type": "integer", "minimum": 0 } }
            }),
        },
        ToolDef {
            name: "palette_load_preset",
            description: "Load one of Pyxross's built-in palettes (ross, pico8, sweetie16, db16, db32, endesga32, aap64).",
            input_schema: json!({
                "type": "object",
                "required": ["preset"],
                "properties": {
                    "preset": {
                        "type": "string",
                        "enum": ["ross", "pico8", "sweetie16", "db16", "db32", "endesga32", "aap64"]
                    }
                }
            }),
        },
        ToolDef {
            name: "palette_extract_from_canvas",
            description: "Extract unique non-transparent colors from the composite canvas, a specific layer, or a rect/region, sorted descending by pixel frequency. Optionally apply them to the active project palette.",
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
                    "max_colors": { "type": "integer", "minimum": 1, "maximum": 256, "description": "Maximum number of colors to return/apply (default: 32)." },
                    "apply_to_palette": { "type": "boolean", "description": "If true, replace the active palette's colors with the extracted list (default: false)." },
                    "name": { "type": "string", "description": "Optional palette name when apply_to_palette=true." }
                }
            }),
        },
        ToolDef {
            name: "color_set_active",
            description: "Set the active primary (foreground) and/or secondary (background) color.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "primary": {},
                    "secondary": {}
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
        "palette_get" => {
            let proj = store.current();
            let (pname, colors) = proj
                .palettes
                .get(proj.active_palette)
                .map(|p| {
                    (
                        p.name.clone(),
                        p.entries()
                            .iter()
                            .map(|&c| color_to_hex(Color::from(c)))
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap_or_else(|| ("None".to_owned(), Vec::new()));
            Some((
                ToolCallResult::json(&json!({
                    "name": pname,
                    "colors": colors,
                    "primary": color_to_hex(proj.color),
                    "secondary": color_to_hex(proj.secondary_color)
                })),
                false,
            ))
        }
        "palette_set_colors" => {
            let Some(arr) = args.get("colors").and_then(|v| v.as_array()) else {
                return Some((ToolCallResult::error("colors array is required"), false));
            };
            let mut entries = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match parse_color(v) {
                    Ok(c) => entries.push([c.r, c.g, c.b, c.a]),
                    Err(e) => {
                        return Some((
                            ToolCallResult::error(format!("colors[{i}]: {e}")),
                            false,
                        ))
                    }
                }
            }
            let proj = store.current_mut();
            if proj.palettes.is_empty() {
                proj.palettes.push(Palette::default());
                proj.active_palette = 0;
            }
            let idx = proj.active_palette.min(proj.palettes.len() - 1);
            if let Some(new_name) = args.get("name").and_then(|v| v.as_str()) {
                if !new_name.trim().is_empty() {
                    proj.palettes[idx].name = new_name.to_owned();
                }
            }
            proj.palettes[idx].colors = entries;
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "name": proj.palettes[idx].name,
                    "count": proj.palettes[idx].colors.len()
                })),
                true,
            ))
        }
        "palette_add_color" => {
            let color = match args
                .get("color")
                .ok_or("color required")
                .and_then(|v| parse_color(v).map_err(|_| "invalid color"))
            {
                Ok(c) => c,
                Err(e) => return Some((ToolCallResult::error(e), false)),
            };
            let proj = store.current_mut();
            if proj.palettes.is_empty() {
                proj.palettes.push(Palette::default());
                proj.active_palette = 0;
            }
            let idx = proj.active_palette.min(proj.palettes.len() - 1);
            proj.palettes[idx]
                .colors
                .push([color.r, color.g, color.b, color.a]);
            let new_idx = proj.palettes[idx].colors.len() - 1;
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({
                    "index": new_idx,
                    "color": color_to_hex(color)
                })),
                true,
            ))
        }
        "palette_remove_color" => {
            let Some(i) = args.get("index").and_then(|v| v.as_u64()).map(|v| v as usize) else {
                return Some((ToolCallResult::error("index is required"), false));
            };
            let proj = store.current_mut();
            let Some(pal) = proj.palettes.get_mut(proj.active_palette) else {
                return Some((ToolCallResult::error("no active palette"), false));
            };
            if i >= pal.colors.len() {
                return Some((
                    ToolCallResult::error(format!("index {i} out of range (len={})", pal.colors.len())),
                    false,
                ));
            }
            pal.colors.remove(i);
            let remaining = pal.colors.len();
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({ "removed": i, "remaining": remaining })),
                true,
            ))
        }
        "palette_load_preset" => {
            let Some(preset) = args.get("preset").and_then(|v| v.as_str()) else {
                return Some((ToolCallResult::error("preset is required"), false));
            };
            let kind = match preset.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
                "ross" => BuiltinPaletteKind::Ross,
                "pico8" => BuiltinPaletteKind::Pico8,
                "sweetie16" => BuiltinPaletteKind::Sweetie16,
                "db16" => BuiltinPaletteKind::Db16,
                "db32" => BuiltinPaletteKind::Db32,
                "endesga32" => BuiltinPaletteKind::Endesga32,
                "aap64" => BuiltinPaletteKind::Aap64,
                other => {
                    return Some((
                        ToolCallResult::error(format!("unknown preset: '{other}'")),
                        false,
                    ))
                }
            };
            let pal = builtin_palette(kind);
            let count = pal.colors.len();
            let pname = pal.name.clone();
            let proj = store.current_mut();
            if proj.palettes.is_empty() {
                proj.palettes.push(pal);
                proj.active_palette = 0;
            } else {
                let idx = proj.active_palette.min(proj.palettes.len() - 1);
                proj.palettes[idx] = pal;
            }
            proj.mark_dirty();
            Some((
                ToolCallResult::json(&json!({ "loaded": pname, "count": count })),
                true,
            ))
        }
        "palette_extract_from_canvas" => {
            let max_colors = args
                .get("max_colors")
                .and_then(|v| v.as_u64())
                .unwrap_or(32)
                .clamp(1, 256) as usize;
            let apply = args
                .get("apply_to_palette")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let (rect, counts) = {
                let proj = store.current();
                let (cw, ch) = proj.layers.canvas_size();
                let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
                    Ok(r) => r,
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                };
                let src_buf = if args.get("layer_id").is_some() || args.get("layer_name").is_some() {
                    let id = match resolve_layer_id(proj, args) {
                        Ok(id) => id,
                        Err(e) => return Some((ToolCallResult::error(e), false)),
                    };
                    let Some(layer) = proj.layers.layer(id) else {
                        return Some((
                            ToolCallResult::error(format!("layer {} not found", id.as_u64())),
                            false,
                        ));
                    };
                    layer.buffer.duplicate()
                } else {
                    proj.layers.composite_layers(&proj.tile_palette)
                };

                let mut map: HashMap<[u8; 4], usize> = HashMap::new();
                for py in rect.y..(rect.y + rect.h) {
                    for px in rect.x..(rect.x + rect.w) {
                        if let Some(c) = src_buf.get_pixel(px as usize, py as usize) {
                            if c.a > 0 {
                                *map.entry([c.r, c.g, c.b, c.a]).or_insert(0) += 1;
                            }
                        }
                    }
                }
                (rect, map)
            };

            let total_unique = counts.len();
            let mut sorted: Vec<([u8; 4], usize)> = counts.into_iter().collect();
            sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            sorted.truncate(max_colors);

            if apply {
                let proj = store.current_mut();
                if proj.palettes.is_empty() {
                    proj.palettes.push(Palette::default());
                    proj.active_palette = 0;
                }
                let idx = proj.active_palette.min(proj.palettes.len() - 1);
                if let Some(new_name) = args.get("name").and_then(|v| v.as_str()) {
                    if !new_name.trim().is_empty() {
                        proj.palettes[idx].name = new_name.to_owned();
                    }
                }
                proj.palettes[idx].colors = sorted.iter().map(|(c, _)| *c).collect();
                proj.mark_dirty();
            }

            let colors_json: Vec<Value> = sorted
                .iter()
                .map(|(rgba, count)| {
                    let c = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
                    json!({
                        "hex": color_to_hex(c),
                        "r": c.r,
                        "g": c.g,
                        "b": c.b,
                        "a": c.a,
                        "count": count
                    })
                })
                .collect();

            Some((
                ToolCallResult::json(&json!({
                    "applied": apply,
                    "rect": { "x": rect.x, "y": rect.y, "width": rect.w, "height": rect.h },
                    "count": colors_json.len(),
                    "total_unique_colors": total_unique,
                    "colors": colors_json
                })),
                apply,
            ))
        }
        "color_set_active" => {
            let proj = store.current_mut();
            let mut changed = false;
            if let Some(p) = args.get("primary") {
                match parse_color(p) {
                    Ok(c) => {
                        proj.color = c;
                        changed = true;
                    }
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                }
            }
            if let Some(s) = args.get("secondary") {
                match parse_color(s) {
                    Ok(c) => {
                        proj.secondary_color = c;
                        changed = true;
                    }
                    Err(e) => return Some((ToolCallResult::error(e), false)),
                }
            }
            Some((
                ToolCallResult::json(&json!({
                    "primary": color_to_hex(proj.color),
                    "secondary": color_to_hex(proj.secondary_color)
                })),
                changed,
            ))
        }
        _ => None,
    }
}
