//! Core MCP JSON-RPC 2.0 dispatcher operating on `&mut ProjectStore`.
//!
//! Used identically by both the live GUI main thread (via `bridge.rs`) and
//! the headless CLI `--mcp` mode (via `stdio.rs`).

use std::fmt::Write as _;

use serde_json::{json, Map, Value};

use crate::core::color::Color;
use crate::mcp::base64;
use crate::mcp::protocol::{
    initialize_result, JsonRpcRequest, JsonRpcResponse, PromptArgument, PromptContent, PromptDef,
    PromptMessage, ResourceContent, ResourceDef, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_METHOD_NOT_FOUND,
};
use crate::mcp::tools::{
    all_tool_defs, color_to_hex, dispatch_tool, project_summary_json,
    vision::encode_project_preview_png,
};
use crate::ui::project::{ProjectSession, ProjectStore};

/// All read-only MCP resources exposed by Pyxross.
pub fn all_resource_defs() -> Vec<ResourceDef> {
    vec![
        ResourceDef {
            uri: "pyxross://workspace/state",
            name: "Workspace State",
            description: "Live JSON snapshot of open projects and the active project's full state.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/manifest",
            name: "Current Project Manifest",
            description: "Serialized .pyxross manifest metadata of the active project.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/preview.png",
            name: "Current Canvas Preview PNG",
            description: "Composite PNG image of the active project's canvas.",
            mime_type: "image/png",
        },
        ResourceDef {
            uri: "pyxross://project/current/palette_symbols",
            name: "Current Palette Symbol Map",
            description: "Active project's 1-char ASCII palette symbol map with hex, RGBA, and optional labels.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/style_guide",
            name: "Current Style Guide",
            description: "Active project's pixel-art style guide rules and per-object design specs.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "pyxross://project/current/progress",
            name: "Current Assist Progress & Landmarks",
            description: "Active project's per-region ready-check progress and recorded anatomical landmarks.",
            mime_type: "application/json",
        },
    ]
}

/// All guided MCP prompts exposed by Pyxross via `prompts/list`.
pub fn all_prompt_defs() -> Vec<PromptDef> {
    vec![
        PromptDef {
            name: "dress_all_directions",
            description: "Live multi-direction sprite dressing workflow seeded with project geometry, palette symbols, style guide, object specs, and ready-check progress.",
            arguments: vec![
                PromptArgument {
                    name: "object",
                    description: "Target garment or accessory name (e.g. 'hoodie', 'armor', 'hat').",
                    required: true,
                },
                PromptArgument {
                    name: "source_region",
                    description: "Completed reference region coordinate 'col,row' used as the visual anchor (e.g. '2,0').",
                    required: true,
                },
                PromptArgument {
                    name: "base_layer",
                    description: "Base character/body layer name for clipping and fit checks (default: 'dog').",
                    required: false,
                },
                PromptArgument {
                    name: "target_layer",
                    description: "Destination layer name for the drawn garment/object (default: 'clothes').",
                    required: false,
                },
                PromptArgument {
                    name: "directions",
                    description: "Total number of directional views to complete (default: '8').",
                    required: false,
                },
            ],
        },
        PromptDef {
            name: "sprite_direction_loop",
            description: "Focused single-direction pixel-art execution checklist from spaced+ruled ASCII and silhouette inspection through constrained drafting, outlining, diagnostic snapshot, and region_ready_check.",
            arguments: vec![
                PromptArgument {
                    name: "region",
                    description: "Target region coordinate 'col,row' to draw or refine (e.g. '1,0').",
                    required: true,
                },
                PromptArgument {
                    name: "reference_region",
                    description: "Completed reference region 'col,row' to match proportions, palette, and lighting (e.g. '2,0').",
                    required: true,
                },
                PromptArgument {
                    name: "base_layer",
                    description: "Base character/body layer name for silhouette clipping and fit checks (optional).",
                    required: false,
                },
                PromptArgument {
                    name: "target_layer",
                    description: "Destination layer name being drawn on (optional).",
                    required: false,
                },
            ],
        },
    ]
}

/// Handle a single JSON-RPC 2.0 message against `store`.
///
/// Returns `(response_opt, mutated)` where:
/// - `response_opt` is `None` for notifications (no `id` field).
/// - `mutated` is `true` when the call modified project/canvas/camera/tool state.
pub fn handle_jsonrpc(store: &mut ProjectStore, raw: Value) -> (Option<Value>, bool) {
    let req: JsonRpcRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => {
            return (
                Some(
                    JsonRpcResponse::err(
                        Value::Null,
                        ERR_INVALID_REQUEST,
                        format!("Invalid JSON-RPC request: {e}"),
                    )
                    .to_value(),
                ),
                false,
            );
        }
    };

    // Notifications (no `id`) receive no JSON-RPC response.
    let Some(id) = req.id else {
        return (None, false);
    };

    let params = req.params.unwrap_or_else(|| json!({}));

    match req.method.as_str() {
        "initialize" => {
            let client_ver = params.get("protocolVersion").and_then(|v| v.as_str());
            let res = initialize_result(client_ver);
            (Some(JsonRpcResponse::ok(id, res).to_value()), false)
        }
        "ping" => (Some(JsonRpcResponse::ok(id, json!({})).to_value()), false),
        "tools/list" => {
            let tools = all_tool_defs();
            (
                Some(JsonRpcResponse::ok(id, json!({ "tools": tools })).to_value()),
                false,
            )
        }
        "tools/call" => {
            let Some(tool_name) = params.get("name").and_then(|v| v.as_str()) else {
                return (
                    Some(
                        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "tools/call requires 'name'")
                            .to_value(),
                    ),
                    false,
                );
            };
            let tool_args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (call_res, mutated) = dispatch_tool(store, tool_name, &tool_args);
            (
                Some(JsonRpcResponse::ok(id, call_res.to_value()).to_value()),
                mutated,
            )
        }
        "resources/list" => {
            let resources = all_resource_defs();
            (
                Some(JsonRpcResponse::ok(id, json!({ "resources": resources })).to_value()),
                false,
            )
        }
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(|v| v.as_str()) else {
                return (
                    Some(
                        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "resources/read requires 'uri'")
                            .to_value(),
                    ),
                    false,
                );
            };
            match read_resource(store, uri) {
                Ok(content) => (
                    Some(JsonRpcResponse::ok(id, json!({ "contents": [content] })).to_value()),
                    false,
                ),
                Err(msg) => (
                    Some(JsonRpcResponse::err(id, ERR_INVALID_PARAMS, msg).to_value()),
                    false,
                ),
            }
        }
        "prompts/list" => {
            let prompts = all_prompt_defs();
            (
                Some(JsonRpcResponse::ok(id, json!({ "prompts": prompts })).to_value()),
                false,
            )
        }
        "prompts/get" => {
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return (
                    Some(
                        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "prompts/get requires 'name'")
                            .to_value(),
                    ),
                    false,
                );
            };
            let prompt_args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match get_prompt(store, name, &prompt_args) {
                Ok((description, messages)) => (
                    Some(
                        JsonRpcResponse::ok(
                            id,
                            json!({
                                "description": description,
                                "messages": messages
                            }),
                        )
                        .to_value(),
                    ),
                    false,
                ),
                Err(msg) => (
                    Some(JsonRpcResponse::err(id, ERR_INVALID_PARAMS, msg).to_value()),
                    false,
                ),
            }
        }
        other => (
            Some(
                JsonRpcResponse::err(id, ERR_METHOD_NOT_FOUND, format!("Unknown method: {other}"))
                    .to_value(),
            ),
            false,
        ),
    }
}

fn read_resource(store: &ProjectStore, uri: &str) -> Result<ResourceContent, String> {
    match uri {
        "pyxross://workspace/state" => {
            let tabs: Vec<Value> = store
                .tabs()
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.id.raw(),
                        "name": t.name,
                        "active": t.active,
                        "dirty": t.dirty
                    })
                })
                .collect();
            let payload = json!({
                "projects": tabs,
                "active_project": project_summary_json(store.current())
            });
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(serde_json::to_string_pretty(&payload).unwrap_or_default()),
                blob: None,
            })
        }
        "pyxross://project/current/manifest" => {
            let doc = store.current().to_document();
            let text = serde_json::to_string_pretty(&doc).map_err(|e| format!("{e}"))?;
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(text),
                blob: None,
            })
        }
        "pyxross://project/current/preview.png" => {
            let png = encode_project_preview_png(store.current())?;
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "image/png".to_owned(),
                text: None,
                blob: Some(base64::encode(&png)),
            })
        }
        "pyxross://project/current/palette_symbols" => {
            let map = &store.current().assist.palette_symbols;
            let mut symbols = Map::new();
            for (&ch, &rgba) in &map.symbols {
                let hex = color_to_hex(Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
                let mut entry = Map::new();
                entry.insert("hex".to_owned(), Value::String(hex));
                entry.insert("rgba".to_owned(), json!(rgba));
                if let Some(label) = map.labels.get(&ch) {
                    entry.insert("label".to_owned(), Value::String(label.clone()));
                }
                symbols.insert(ch.to_string(), Value::Object(entry));
            }
            let payload = json!({
                "symbols": symbols,
                "transparent": ".",
                "unknown": "?"
            });
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(serde_json::to_string_pretty(&payload).unwrap_or_default()),
                blob: None,
            })
        }
        "pyxross://project/current/style_guide" => {
            let text = serde_json::to_string_pretty(&store.current().assist.style_guide)
                .map_err(|e| format!("{e}"))?;
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(text),
                blob: None,
            })
        }
        "pyxross://project/current/progress" => {
            let assist = &store.current().assist;
            let payload = json!({
                "progress": assist.progress,
                "landmarks": assist.landmarks
            });
            Ok(ResourceContent {
                uri: uri.to_owned(),
                mime_type: "application/json".to_owned(),
                text: Some(serde_json::to_string_pretty(&payload).unwrap_or_default()),
                blob: None,
            })
        }
        _ => Err(format!("Unknown resource URI: {uri}")),
    }
}

fn required_prompt_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Prompt requires non-empty string argument '{key}'"))
}

fn optional_prompt_arg(args: &Value, key: &str) -> Option<String> {
    let val = args.get(key)?;
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    } else if let Some(n) = val.as_i64() {
        return Some(n.to_string());
    } else if let Some(n) = val.as_u64() {
        return Some(n.to_string());
    }
    None
}

fn get_prompt(
    store: &ProjectStore,
    name: &str,
    args: &Value,
) -> Result<(&'static str, Vec<PromptMessage>), String> {
    let proj = store.current();
    match name {
        "dress_all_directions" => {
            let object = required_prompt_arg(args, "object")?;
            let source_region = required_prompt_arg(args, "source_region")?;
            let base_layer =
                optional_prompt_arg(args, "base_layer").unwrap_or_else(|| "dog".to_owned());
            let target_layer =
                optional_prompt_arg(args, "target_layer").unwrap_or_else(|| "clothes".to_owned());
            let directions =
                optional_prompt_arg(args, "directions").unwrap_or_else(|| "8".to_owned());

            let text = build_dress_all_directions_prompt(
                proj,
                object,
                source_region,
                &base_layer,
                &target_layer,
                &directions,
            );
            Ok((
                "Multi-direction sprite dressing workflow with live project context",
                vec![PromptMessage {
                    role: "user",
                    content: PromptContent::text(text),
                }],
            ))
        }
        "sprite_direction_loop" => {
            let region = required_prompt_arg(args, "region")?;
            let reference_region = required_prompt_arg(args, "reference_region")?;
            let base_layer = optional_prompt_arg(args, "base_layer");
            let target_layer = optional_prompt_arg(args, "target_layer");

            let text = build_sprite_direction_loop_prompt(
                proj,
                region,
                reference_region,
                base_layer.as_deref(),
                target_layer.as_deref(),
            );
            Ok((
                "Single-direction pixel-art inspection, drafting, and ready-check checklist",
                vec![PromptMessage {
                    role: "user",
                    content: PromptContent::text(text),
                }],
            ))
        }
        _ => Err(format!("Unknown prompt: {name}")),
    }
}

fn append_live_project_header(out: &mut String, proj: &ProjectSession) {
    let (cw, ch) = proj.layers.canvas_size();
    let tw = proj.tile_size.w.max(1) as usize;
    let th = proj.tile_size.h.max(1) as usize;
    let cols = cw / tw;
    let rows = ch / th;

    let _ = writeln!(out, "## Live Project State");
    let _ = writeln!(
        out,
        "- Project: `{}` | Canvas: `{}x{}` | Tile/Region Size: `{}x{}` | Region Grid: `{}x{}` ({} regions)",
        proj.name,
        cw,
        ch,
        tw,
        th,
        cols,
        rows,
        cols * rows
    );

    let layer_names: Vec<String> = proj
        .layers
        .iter()
        .map(|l| {
            let mut flags = Vec::new();
            if !l.visible {
                flags.push("hidden");
            }
            if l.locked {
                flags.push("locked");
            }
            if flags.is_empty() {
                format!("`{}`", l.name)
            } else {
                format!("`{}` ({})", l.name, flags.join(", "))
            }
        })
        .collect();
    let _ = writeln!(out, "- Layers (bottom -> top): {}", layer_names.join(", "));
}

fn append_palette_symbols_summary(out: &mut String, proj: &ProjectSession) {
    let map = &proj.assist.palette_symbols;
    let _ = writeln!(out, "\n### Palette Symbols");
    if map.symbols.is_empty() {
        let _ = writeln!(
            out,
            "- None configured yet. Call `palette_symbols_set` (or `palette_symbols_get` with auto-populate) before drawing so ASCII grids share locked 1-char keys (`.` = transparent, `?` = unmapped)."
        );
    } else {
        for (&ch, &rgba) in &map.symbols {
            let hex = color_to_hex(Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
            if let Some(label) = map.labels.get(&ch) {
                let _ = writeln!(out, "- `{ch}` = `{hex}` ({label})");
            } else {
                let _ = writeln!(out, "- `{ch}` = `{hex}`");
            }
        }
    }
}

fn append_style_guide_summary(out: &mut String, proj: &ProjectSession, focus_object: Option<&str>) {
    let sg = &proj.assist.style_guide;
    let _ = writeln!(out, "\n### Style Guide");
    if sg.is_empty() {
        let _ = writeln!(
            out,
            "- No style guide recorded yet. Inspect the reference region and lock lighting/outline rules with `style_guide_set`."
        );
        return;
    }
    if let Some(ref light) = sg.light_dir {
        let _ = writeln!(out, "- Light direction: {light}");
    }
    if let Some(px) = sg.outline_px {
        let _ = writeln!(out, "- Outline width: {px}px");
    }
    if let Some(ref rules) = sg.outline_rules {
        let _ = writeln!(out, "- Outline rules: {rules}");
    }
    if let Some(ref dithering) = sg.dithering {
        let _ = writeln!(out, "- Dithering: {dithering}");
    }
    if let Some(ref notes) = sg.notes {
        let _ = writeln!(out, "- Notes: {notes}");
    }
    if let Some(obj) = focus_object {
        if let Some(spec) = sg.object_specs.get(obj) {
            let _ = writeln!(out, "- Object spec for `{obj}`: {spec}");
        } else if !sg.object_specs.is_empty() {
            let keys: Vec<&str> = sg.object_specs.keys().map(String::as_str).collect();
            let _ = writeln!(
                out,
                "- No object spec recorded for `{obj}` yet (existing object_specs: {}).",
                keys.join(", ")
            );
        }
    } else if !sg.object_specs.is_empty() {
        let _ = writeln!(out, "- Object specs:");
        for (k, v) in &sg.object_specs {
            let _ = writeln!(out, "  - `{k}`: {v}");
        }
    }
}

fn append_progress_summary(out: &mut String, proj: &ProjectSession, focus_regions: &[&str]) {
    let assist = &proj.assist;
    let _ = writeln!(out, "\n### Current Progress & Landmarks");
    if assist.progress.is_empty() {
        let _ = writeln!(out, "- Region progress: no regions have been checked yet.");
    } else {
        let mut ready_list = Vec::new();
        let mut pending_list = Vec::new();
        for (region_key, prog) in &assist.progress {
            if prog.ready {
                ready_list.push(format!("`{region_key}` ({})", prog.status));
            } else {
                let issues = if prog.blocking_issues.is_empty() {
                    String::new()
                } else {
                    format!(" — blocking: {}", prog.blocking_issues.join("; "))
                };
                pending_list.push(format!("`{region_key}` ({}{issues})", prog.status));
            }
        }
        if !ready_list.is_empty() {
            let _ = writeln!(out, "- Passed `ready_check`: {}", ready_list.join(", "));
        }
        if !pending_list.is_empty() {
            let _ = writeln!(out, "- Pending / needs fixes: {}", pending_list.join(", "));
        }
    }

    if !focus_regions.is_empty() {
        for &rk in focus_regions {
            if let Some(lms) = assist.landmarks.get(rk) {
                let items: Vec<String> = lms
                    .iter()
                    .map(|lm| match &lm.note {
                        Some(n) if !n.is_empty() => format!("{}@({},{}) [{}]", lm.name, lm.x, lm.y, n),
                        _ => format!("{}@({},{})", lm.name, lm.x, lm.y),
                    })
                    .collect();
                let _ = writeln!(out, "- Landmarks for `{rk}`: {}", items.join(", "));
            }
        }
    } else if !assist.landmarks.is_empty() {
        let keys: Vec<String> = assist
            .landmarks
            .iter()
            .map(|(k, v)| format!("`{k}` ({} pts)", v.len()))
            .collect();
        let _ = writeln!(out, "- Recorded landmarks: {}", keys.join(", "));
    }
}

fn build_dress_all_directions_prompt(
    proj: &ProjectSession,
    object: &str,
    source_region: &str,
    base_layer: &str,
    target_layer: &str,
    directions: &str,
) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "# Multi-Direction Sprite Workflow: Dress `{object}` ({directions} directions)"
    );
    let _ = writeln!(
        out,
        "Anchor reference region: `{source_region}` | Base layer: `{base_layer}` | Target layer: `{target_layer}`\n"
    );

    append_live_project_header(&mut out, proj);
    append_palette_symbols_summary(&mut out, proj);
    append_style_guide_summary(&mut out, proj, Some(object));
    append_progress_summary(&mut out, proj, &[]);

    let _ = writeln!(
        out,
        "\n## Strategy: Direction Order & Symmetry\n\
         1. Save a safety rollback snapshot first with `checkpoint_save` (e.g. `before_{object}`).\n\
         2. Inspect the anchor region `{source_region}` using `canvas_inspect_ascii(spaced=true, rulers=true, use_project_symbols=true)`, `canvas_silhouette_profile`, and `landmark_get`/`landmark_set` to lock exact hem, collar, shoulder, and sleeve heights.\n\
         3. Follow the silhouette-first direction order: **side -> front-side -> back-side -> front -> back**.\n\
         4. For symmetric opposite views (e.g. left <-> right, front-left <-> front-right, back-left <-> back-right), bootstrap via `region_mirror` from the verified side, then adjust directional light (`style_guide.light_dir`) and any asymmetric/chiral details instead of redrawing from scratch.\n\
         5. Skip directions already marked `ready: true` above unless re-verifying consistency.\n\
         \n## Per-Direction Tool Loop (Repeat for Each Remaining Direction)\n\
         1. **Inspect & Align**: Call `canvas_inspect_ascii(spaced=true, rulers=true, use_project_symbols=true)` on `{base_layer}` and `{target_layer}`, `canvas_silhouette_profile` on `{base_layer}`, `landmark_get`/`landmark_set` for key vertical anchors, and `canvas_overlay` to see exact coverage/overhangs.\n\
         2. **Optional 3D Massing Check**: When wrap-around volume or foreshortening is ambiguous, call `render_voxel_guide` before committing pixels.\n\
         3. **Constrained Draft**: Bootstrap with `region_copy` or `region_mirror`, or draw directly with `draw_ascii_grid` (`use_project_symbols=true`, `grid`/`patch_rows`) / `draw_construct` using `clip_layer_name: \"{base_layer}\"`, `max_expand_px`, and `forbid_layer_name` to prevent bleed over protected anatomy. Test risky passes with `dry_run: true` first.\n\
         4. **Shade & Outline**: Apply lighting with `draw_auto_shade` or targeted `draw_ascii_grid` `patch_rows`, then crisp 1px borders/seams with `draw_auto_outline`.\n\
         5. **Visual Audit**: Render `canvas_diagnostic_snapshot` (rulers + pixel grid + lint markers) and use `canvas_compare` for mirrored/reference checks.\n\
         6. **Mandatory Gate**: Call `region_ready_check` on the completed region (`layer_name: \"{target_layer}\"`, reference `\"{base_layer}\"`). Fix every blocking issue (using `canvas_autofix` or surgical edits) until `ready: true`, then save a milestone via `checkpoint_save`.\n\
         \n## Final Delivery Gate\n\
         - Run `anim_consistency_report` across all {directions} directional regions (verifying bbox/area ranges, centroid stability, shared palette purity, and mirror-pair checks).\n\
         - Run `canvas_compare` on symmetric pairs to confirm silhouette parity and intentional lighting/chirality diffs.\n\
         - Do not consider `{object}` complete until every direction passes `region_ready_check` and `anim_consistency_report` reports clean consistency."
    );
    out
}

fn build_sprite_direction_loop_prompt(
    proj: &ProjectSession,
    region: &str,
    reference_region: &str,
    base_layer: Option<&str>,
    target_layer: Option<&str>,
) -> String {
    let base_desc = base_layer.unwrap_or("<base_layer>");
    let target_desc = target_layer.unwrap_or("<target_layer>");

    let mut out = String::with_capacity(1600);
    let _ = writeln!(
        out,
        "# Single-Direction Loop: Region `{region}` (Reference `{reference_region}`)"
    );
    let _ = writeln!(
        out,
        "Base layer: `{base_desc}` | Target layer: `{target_desc}`\n"
    );

    append_live_project_header(&mut out, proj);
    append_palette_symbols_summary(&mut out, proj);
    append_style_guide_summary(&mut out, proj, None);
    append_progress_summary(&mut out, proj, &[reference_region, region]);

    let _ = writeln!(
        out,
        "\n## Step-by-Step Execution Checklist for `{region}`\n\
         1. **Inspect Reference & Target**:\n\
            - Call `canvas_inspect_ascii(spaced=true, rulers=true, use_project_symbols=true)` on `{reference_region}` and `{region}`.\n\
            - Call `canvas_silhouette_profile` on `{base_desc}` for both `{reference_region}` and `{region}` to match row widths and vertical spans.\n\
            - Call `landmark_get` (and record missing joint/hem/collar coordinates for `{region}` with `landmark_set`).\n\
            - Call `canvas_overlay` between `{base_desc}` and `{target_desc}` on `{region}` to verify current overlap and IoU.\n\
         2. **Draft with Guardrails**:\n\
            - If `{region}` shares geometry with `{reference_region}`, start with `region_copy` or `region_mirror`.\n\
            - Draw or patch `{target_desc}` with `draw_ascii_grid` (`use_project_symbols=true`, `grid`/`patch_rows`) or `draw_construct` using `clip_layer_name: \"{base_desc}\"` (+ `max_expand_px` and optional `forbid_layer_name`).\n\
            - Use `dry_run: true` to preview clipped/rejected pixels before committing.\n\
         3. **Outline & Shade**:\n\
            - Run `draw_auto_outline` (with `clip_layer_name` / `forbid_layer_name`) for crisp 1px outer contours and articulation seams.\n\
            - Align highlights and shadows with the project style guide.\n\
         4. **Visual & Diagnostic Inspection**:\n\
            - Call `canvas_diagnostic_snapshot` on `{region}` with rulers, pixel grid, and lint overlays.\n\
            - Optionally call `canvas_compare` against `{reference_region}` (with mirror if symmetric).\n\
         5. **Mandatory Ready Check**:\n\
            - Call `region_ready_check` on `{region}` (`layer_name: \"{target_desc}\"`, reference `\"{base_desc}\"`).\n\
            - Resolve all blocking issues (`canvas_autofix` or targeted `patch_rows`) and re-run `region_ready_check` until `ready: true`."
    );
    out
}
