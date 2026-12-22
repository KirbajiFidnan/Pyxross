//! High-level AI pixel-art assist MCP tools: perception, diagnostic snapshots,
//! linting, conservative autofix, OKLab ramp synthesis, procedural geometric
//! construction, auto-outline/sel-out, 2.5D profile auto-shading, component
//! surgical editing / anchor warping, and declarative sprite compilation.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::core::assist::color_ramp::{extract_ramps_from_buffer, synthesize_ramp, RampSpec};
use crate::core::assist::constraints::{ClipMask, EditConstraints};
use crate::core::assist::lint::{
    autofix_region, lint_region, AutoFixOptions, AutoFixSummary, LintOptions, LintReport,
};
use crate::core::assist::perception::{
    analyze_components, audit_layer_fit, extract_skeleton_and_landmarks, render_diagnostic_png,
    DiagnosticMarkers, DiagnosticPngOptions,
};
use crate::core::assist::primitives::{
    apply_symmetry, draw_cylindrical_wrap, draw_limb_chain, draw_pixel_perfect_curve,
    draw_tapered_capsule, eval_sdf_boolean, SdfNode, SdfOp, SdfPrimitive, SymmetrySourceSide,
};
use crate::core::assist::recipe::{compile_recipe_into_buffers, SpriteRecipe};
use crate::core::assist::shading::{
    apply_25d_shading, apply_outline, DitherKind, MaterialKind, OutlineConnectivity,
    OutlineOptions, OutlinePlacement, ShadingOptions, ShadingProfile,
};
use crate::core::assist::warp::{
    edit_component_pixels, piecewise_anchor_warp, AnchorPair, ComponentEditOp,
};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::layer_commands::LayerAddCommand;
use crate::core::math::Rect2i;
use crate::core::palette::Palette;
use crate::core::transform::TransformAlgorithm;
use crate::core::undo::{CompositeCommand, DeltaRecorder};
use crate::mcp::protocol::{ToolCallResult, ToolDef};
use crate::mcp::tools::{
    color_to_hex, edit_layer_region_undoable, parse_color, parse_region_or_rect, resolve_layer_id,
};
use crate::ui::project::{ProjectSession, ProjectStore};

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "canvas_perceive",
            description: "Analyze connected same-color pixel components, optional Zhang-Suen morphological skeleton & structural landmarks, and optional layer-to-reference fit audit (overhangs, gaps, forbidden overlaps).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "layer_id": { "type": "integer", "description": "Optional target layer id (defaults to composite if neither layer_id nor layer_name is provided)." },
                    "layer_name": { "type": "string", "description": "Optional target layer name." },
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
                    "eight_connected": { "type": "boolean", "description": "Use 8-connectivity for component segmentation (default: false)." },
                    "include_skeleton": { "type": "boolean", "description": "Extract silhouette symmetry, Zhang-Suen skeleton, endpoints/junctions, and constrictions (default: true)." },
                    "reference_layer_name": { "type": "string", "description": "Optional reference layer name for audit_layer_fit." },
                    "forbid_layer_name": { "type": "string", "description": "Optional forbidden-overlap mask layer name used with reference_layer_name." }
                }
            }),
        },
        ToolDef {
            name: "canvas_diagnostic_snapshot",
            description: "Render an upscaled diagnostic PNG with optional coordinate rulers, checkerboard, pixel grid, component bounding boxes, and color-coded pixel-art lint markers (orphans, pinholes, doubles, jaggies).",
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
                    "scale": { "type": "integer", "minimum": 2, "maximum": 16, "description": "Upscale factor (default: 6)." },
                    "checkerboard": { "type": "boolean", "description": "Draw transparency checkerboard (default: true)." },
                    "grid": { "type": "boolean", "description": "Draw pixel grid (default: true)." },
                    "show_rulers": { "type": "boolean", "description": "Draw coordinate rulers (default: true)." },
                    "show_component_boxes": { "type": "boolean", "description": "Draw connected component bounding boxes (default: false)." },
                    "show_lint_markers": { "type": "boolean", "description": "Run lint_region and overlay lint markers (default: true)." },
                    "allowed_palette": { "description": "Optional array of hex colors or 'project' for palette leak checking." }
                }
            }),
        },
        ToolDef {
            name: "canvas_lint",
            description: "Run pixel-art quality lint checks: exterior orphans, isolated detail pixels, pinholes, L-corner outline doubles, jaggies, banding runs, pillow shading score, palette leaks, low-contrast OKLab pairs, and border clipping.",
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
                    "allowed_palette": { "description": "Optional array of hex colors or 'project' to use active project palette." },
                    "low_contrast_threshold": { "type": "number", "description": "OKLab distance threshold for low-contrast pairs (default: 0.03)." }
                }
            }),
        },
        ToolDef {
            name: "canvas_autofix",
            description: "Conservatively clean pinholes, exterior orphans, L-corner outline doubles, and optional palette leaks on a layer (undoable). Never deletes intentional interior isolated detail pixels.",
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
                    "fill_pinholes": { "type": "boolean", "description": "Default: true." },
                    "remove_exterior_orphans": { "type": "boolean", "description": "Default: true." },
                    "trim_outline_doubles": { "type": "boolean", "description": "Default: true." },
                    "snap_to_palette": { "description": "Optional array of hex colors or 'project' to snap opaque pixels to nearest OKLab palette entry." }
                }
            }),
        },
        ToolDef {
            name: "palette_synthesize_ramp",
            description: "Synthesize a hue-shifted OKLab pixel-art color ramp from a base_color, or extract hue-clustered ramps from the canvas. Optionally appends synthesized colors to the active project palette.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "base_color": { "description": "Base color (hex string or [r,g,b,a]) for ramp synthesis." },
                    "steps": { "type": "integer", "minimum": 2, "maximum": 12, "description": "Number of stops in synthesized ramp (default: 5)." },
                    "l_min": { "type": "number", "description": "Optional minimum OKLab lightness (0..1)." },
                    "l_max": { "type": "number", "description": "Optional maximum OKLab lightness (0..1)." },
                    "shadow_cool_shift": { "type": "number", "description": "Optional cool shift toward blue-violet in shadows (0..1)." },
                    "light_warm_shift": { "type": "number", "description": "Optional warm shift toward yellow in highlights (0..1)." },
                    "extract_from_canvas": { "type": "boolean", "description": "If true, extract ramps from canvas/layer instead of synthesizing from base_color." },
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
                    "max_ramps": { "type": "integer", "minimum": 1, "maximum": 32, "description": "Maximum ramps to extract when extract_from_canvas=true (default: 6)." },
                    "add_to_project_palette": { "type": "boolean", "description": "Append generated colors to active project palette (default: false)." }
                }
            }),
        },
        ToolDef {
            name: "draw_construct",
            description: "Draw procedural pixel-art geometric primitives with optional atomic edit constraints (alpha_lock, palette_lock, clip_layer_name + max_expand_px, forbid_layer_name). Supports curve, capsule, limb_chain, sdf_boolean, cylindrical_wrap, and symmetry.",
            input_schema: json!({
                "type": "object",
                "required": ["kind"],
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
                    "kind": {
                        "type": "string",
                        "enum": ["curve", "capsule", "limb_chain", "sdf_boolean", "cylindrical_wrap", "symmetry"]
                    },
                    "color": { "description": "Color for geometry ops (defaults to primary color if omitted)." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" },
                    "control_points": { "type": "array", "description": "For kind='curve': [[x,y], ...]." },
                    "closed": { "type": "boolean" },
                    "filled": { "type": "boolean" },
                    "thickness": { "type": "integer", "minimum": 1 },
                    "p0": { "description": "For kind='capsule': [x, y]." },
                    "r0": { "type": "number" },
                    "p1": { "description": "For kind='capsule': [x, y]." },
                    "r1": { "type": "number" },
                    "joints": { "type": "array", "description": "For kind='limb_chain': [[x, y, r], ...]." },
                    "nodes": { "type": "array", "description": "For kind='sdf_boolean': list of SDF CSG nodes." },
                    "center_x": { "type": "number", "description": "For kind='cylindrical_wrap'." },
                    "y_top": { "type": "integer", "description": "For kind='cylindrical_wrap'." },
                    "radius_x": { "type": "number", "description": "For kind='cylindrical_wrap'." },
                    "curvature_y": { "type": "number", "description": "For kind='cylindrical_wrap'." },
                    "yaw_deg": { "type": "number", "description": "For kind='cylindrical_wrap'." },
                    "pattern": { "type": "array", "description": "For kind='cylindrical_wrap': 2D array of nullable hex colors." },
                    "axis_x": { "type": "number", "description": "For kind='symmetry'." },
                    "side": { "type": "string", "enum": ["left_to_right", "right_to_left"] },
                    "far_scale": { "type": "number", "description": "For kind='symmetry' (default: 1.0; <1.0 for 3/4 foreshortening)." }
                }
            }),
        },
        ToolDef {
            name: "draw_auto_outline",
            description: "Generate a crisp outside/inside pixel-art outline (optionally directional sel-out) and articulation seams against adjacent layers, with optional edit constraints (undoable).",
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
                    "placement": { "type": "string", "enum": ["outside", "inside"], "description": "Default: 'outside'." },
                    "connectivity": { "type": "string", "enum": ["clean4", "full8"], "description": "Default: 'clean4'." },
                    "color": { "description": "Outline color (default: '#14141eff')." },
                    "selout": { "type": "boolean", "description": "Enable directional selective outline (default: false)." },
                    "light_dir": { "type": "array", "description": "2D light direction [x, y] (default: [-0.7, -0.7])." },
                    "outline_ramp": { "description": "Optional ramp (array of hex colors or 'project') for selout." },
                    "seam_against_layers": { "type": "array", "items": { "type": "string" }, "description": "Optional adjacent layer names for articulation seams." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "draw_auto_shade",
            description: "Apply directional 2.5D geometric profile auto-shading quantized strictly onto a color ramp, with material response, ordered dithering, ambient occlusion from occluder layers, and optional edit constraints (undoable).",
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
                    "profile": {
                        "type": "string",
                        "enum": ["cylinder_v", "cylinder_h", "dome", "flat_bevel", "drape"],
                        "description": "Default: 'cylinder_v'."
                    },
                    "bevel_px": { "type": "number", "description": "For profile='flat_bevel' (default: 2.0)." },
                    "folds": { "type": "number", "description": "For profile='drape' (default: 3.0)." },
                    "amplitude": { "type": "number", "description": "For profile='drape' (default: 0.35)." },
                    "light_dir": { "type": "array", "description": "3D light direction [x, y, z] (default: [-0.55, -0.55, 0.63])." },
                    "ramp": { "description": "Dark-to-light ramp (array of hex colors or 'project'). Provide either ramp or base_color." },
                    "base_color": { "description": "Base color to synthesize a ramp when ramp is omitted." },
                    "steps": { "type": "integer", "minimum": 2, "maximum": 12, "description": "Ramp steps when using base_color (default: 5)." },
                    "material": {
                        "type": "string",
                        "enum": ["matte", "metal", "cloth", "rough_cluster"],
                        "description": "Default: 'matte'."
                    },
                    "seed": { "type": "integer", "description": "Seed for material='rough_cluster' (default: 42)." },
                    "density": { "type": "number", "description": "Density for material='rough_cluster' (default: 0.35)." },
                    "dither": {
                        "type": "string",
                        "enum": ["none", "bayer2x2", "bayer4x4", "checker", "weave_h", "diagonal"],
                        "description": "Default: 'none'."
                    },
                    "ao_strength": { "type": "number", "description": "Ambient occlusion strength (default: 0.28)." },
                    "occluder_layers": { "type": "array", "items": { "type": "string" } },
                    "target_color": { "description": "Optional: shade only pixels matching this color." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "edit_component_or_warp",
            description: "Surgically edit a single connected component (move, erase, recolor_ramp, rotate) by component_id from canvas_perceive, or warp a region via palette-pure inverse Shepard radial-basis anchor pairs (undoable).",
            input_schema: json!({
                "type": "object",
                "required": ["mode"],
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
                    "mode": { "type": "string", "enum": ["component", "anchor_warp"] },
                    "component_id": { "type": "integer", "minimum": 1, "description": "For mode='component': component ID from canvas_perceive." },
                    "eight_connected": { "type": "boolean", "description": "For mode='component': connectivity (default: false)." },
                    "op": { "type": "string", "enum": ["move", "erase", "recolor_ramp", "rotate"], "description": "For mode='component'." },
                    "dx": { "type": "integer", "description": "For op='move'." },
                    "dy": { "type": "integer", "description": "For op='move'." },
                    "ramp": { "description": "For op='recolor_ramp': array of hex colors or 'project'." },
                    "angle_deg": { "type": "number", "description": "For op='rotate'." },
                    "algorithm": { "type": "string", "enum": ["rotsprite", "clean_edge", "rotxel", "pyx_rot"], "description": "For op='rotate' (default: 'rotsprite')." },
                    "anchors": {
                        "type": "array",
                        "description": "For mode='anchor_warp': [{src: [x,y], dst: [x,y]}, ...]."
                    },
                    "falloff_radius": { "type": "number", "description": "For mode='anchor_warp' (default: 0.0)." },
                    "alpha_lock": { "type": "boolean" },
                    "palette_lock": { "description": "Array of hex colors or 'project'." },
                    "clip_layer_name": { "type": "string" },
                    "max_expand_px": { "type": "integer" },
                    "forbid_layer_name": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "compile_sprite",
            description: "Compile a declarative SpriteRecipe into per-part pixel buffers and apply all target layers onto the project as a single atomic undoable CompositeCommand.",
            input_schema: json!({
                "type": "object",
                "properties": {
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
                    "recipe": { "type": "object", "description": "Declarative SpriteRecipe JSON. May also be passed as top-level palettes/parts/light_dir/autofix/run_lint fields." },
                    "clear_target_layers": { "type": "boolean", "description": "Clear the target rect on existing layers before blitting compiled parts (default: false)." }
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
        "canvas_perceive" => Some(handle_canvas_perceive(store, args)),
        "canvas_diagnostic_snapshot" => Some(handle_canvas_diagnostic_snapshot(store, args)),
        "canvas_lint" => Some(handle_canvas_lint(store, args)),
        "canvas_autofix" => Some(handle_canvas_autofix(store, args)),
        "palette_synthesize_ramp" => Some(handle_palette_synthesize_ramp(store, args)),
        "draw_construct" => Some(handle_draw_construct(store, args)),
        "draw_auto_outline" => Some(handle_draw_auto_outline(store, args)),
        "draw_auto_shade" => Some(handle_draw_auto_shade(store, args)),
        "edit_component_or_warp" => Some(handle_edit_component_or_warp(store, args)),
        "compile_sprite" => Some(handle_compile_sprite(store, args)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tool handlers
// ---------------------------------------------------------------------------

fn handle_canvas_perceive(store: &ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let eight_connected = args
        .get("eight_connected")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let include_skeleton = args
        .get("include_skeleton")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let src_buf = match get_source_buffer(proj, args) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let comp_map = analyze_components(&src_buf, rect, eight_connected);
    let components: Vec<Value> = comp_map
        .components
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "color": rgba_to_hex(c.color),
                "pixel_count": c.pixel_count,
                "bbox": c.bbox,
                "centroid": c.centroid,
                "touches_border": c.touches_border,
                "is_enclosed": c.is_enclosed,
                "neighbors": c.neighbors
            })
        })
        .collect();

    let skeleton = if include_skeleton {
        Some(extract_skeleton_and_landmarks(&src_buf, rect))
    } else {
        None
    };

    let layer_fit = if let Some(ref_name) = args
        .get("reference_layer_name")
        .and_then(|v| v.as_str())
    {
        let ref_buf = match find_layer_buffer_by_name(proj, ref_name) {
            Ok(b) => b,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        let forbid_buf = if let Some(forbid_name) =
            args.get("forbid_layer_name").and_then(|v| v.as_str())
        {
            match find_layer_buffer_by_name(proj, forbid_name) {
                Ok(b) => Some(b),
                Err(e) => return (ToolCallResult::error(e), false),
            }
        } else {
            None
        };
        Some(audit_layer_fit(&src_buf, &ref_buf, rect, forbid_buf.as_ref()))
    } else {
        None
    };

    let mut payload = json!({
        "analyzed_rect": rect_to_json(rect),
        "components": components
    });
    if let Some(obj) = payload.as_object_mut() {
        if let Some(skel) = skeleton {
            obj.insert("skeleton".to_owned(), json!(skel));
        }
        if let Some(fit) = layer_fit {
            obj.insert("layer_fit".to_owned(), json!(fit));
        }
    }
    (ToolCallResult::json(&payload), false)
}

fn handle_canvas_diagnostic_snapshot(store: &ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let scale = args
        .get("scale")
        .and_then(|v| v.as_u64())
        .unwrap_or(6)
        .clamp(2, 16) as usize;
    let checkerboard = args
        .get("checkerboard")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let grid = args.get("grid").and_then(|v| v.as_bool()).unwrap_or(true);
    let show_rulers = args
        .get("show_rulers")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let show_component_boxes = args
        .get("show_component_boxes")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let show_lint_markers = args
        .get("show_lint_markers")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let allowed_palette = match parse_palette_arg(proj, args.get("allowed_palette")) {
        Ok(p) => p,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let src_buf = match get_source_buffer(proj, args) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut markers = DiagnosticMarkers::default();
    let mut marker_counts = Value::Null;
    if show_lint_markers {
        let lint_opts = LintOptions {
            allowed_palette,
            low_contrast_threshold: 0.03,
        };
        let report = lint_region(&src_buf, rect, &lint_opts);
        markers.orphans = report
            .exterior_orphans
            .iter()
            .map(|&[x, y]| (x, y))
            .collect();
        markers.pinholes = report.pinholes.iter().map(|&[x, y]| (x, y)).collect();
        markers.doubles = report.doubles.iter().map(|&[x, y]| (x, y)).collect();
        markers.jaggies = report.jaggies.iter().map(|&[x, y]| (x, y)).collect();
        marker_counts = json!({
            "orphans": markers.orphans.len(),
            "pinholes": markers.pinholes.len(),
            "doubles": markers.doubles.len(),
            "jaggies": markers.jaggies.len(),
            "palette_leaks": report.palette_leaks.len()
        });
    }

    let opts = DiagnosticPngOptions {
        scale,
        checkerboard,
        grid,
        show_rulers,
        show_component_boxes,
        markers,
    };

    match render_diagnostic_png(&src_buf, rect, &opts) {
        Ok((out_w, out_h, png_bytes)) => {
            let meta = json!({
                "rect": rect_to_json(rect),
                "scale": scale,
                "image_width": out_w,
                "image_height": out_h,
                "lint_marker_counts": marker_counts
            });
            (ToolCallResult::image_png(&png_bytes, Some(meta)), false)
        }
        Err(e) => (ToolCallResult::error(e), false),
    }
}

fn handle_canvas_lint(store: &ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let allowed_palette = match parse_palette_arg(proj, args.get("allowed_palette")) {
        Ok(p) => p,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let low_contrast_threshold = args
        .get("low_contrast_threshold")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .map(|v| (v as f32).clamp(0.0001, 0.25))
        .unwrap_or(0.03);

    let src_buf = match get_source_buffer(proj, args) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let opts = LintOptions {
        allowed_palette,
        low_contrast_threshold,
    };
    let report = lint_region(&src_buf, rect, &opts);
    (ToolCallResult::json(&lint_report_to_json(&report)), false)
}

fn handle_canvas_autofix(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let fill_pinholes = args
        .get("fill_pinholes")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let remove_exterior_orphans = args
        .get("remove_exterior_orphans")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let trim_outline_doubles = args
        .get("trim_outline_doubles")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let snap_to_palette = match parse_palette_arg(proj, args.get("snap_to_palette")) {
        Ok(p) => p,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let opts = AutoFixOptions {
        fill_pinholes,
        remove_exterior_orphans,
        trim_outline_doubles,
        snap_to_palette: snap_to_palette.clone(),
    };

    let mut summary = AutoFixSummary {
        pinholes_filled: 0,
        exterior_orphans_removed: 0,
        doubles_trimmed: 0,
        palette_pixels_snapped: 0,
    };

    let changed = match edit_layer_region_undoable(proj, layer_id, rect, "AutoFix", |buf| {
        summary = autofix_region(buf, rect, &opts);
    }) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let post_lint = {
        let layer = proj.layers.layer(layer_id).unwrap();
        lint_region(
            &layer.buffer,
            rect,
            &LintOptions {
                allowed_palette: snap_to_palette,
                low_contrast_threshold: 0.03,
            },
        )
    };

    (
        ToolCallResult::json(&json!({
            "changed": changed,
            "summary": summary,
            "lint": lint_report_to_json(&post_lint)
        })),
        changed,
    )
}

fn handle_palette_synthesize_ramp(
    store: &mut ProjectStore,
    args: &Value,
) -> (ToolCallResult, bool) {
    let extract_from_canvas = args
        .get("extract_from_canvas")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let add_to_project_palette = args
        .get("add_to_project_palette")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let ramps: Vec<Vec<Color>> = if extract_from_canvas {
        let proj = store.current();
        let (cw, ch) = proj.layers.canvas_size();
        let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
            Ok(r) => r,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        let max_ramps = args
            .get("max_ramps")
            .and_then(|v| v.as_u64())
            .unwrap_or(6)
            .clamp(1, 32) as usize;
        let src_buf = match get_source_buffer(proj, args) {
            Ok(b) => b,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        extract_ramps_from_buffer(&src_buf, rect, max_ramps)
    } else {
        let Some(base_val) = args.get("base_color") else {
            return (
                ToolCallResult::error("base_color is required unless extract_from_canvas=true"),
                false,
            );
        };
        let base = match parse_color(base_val) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        let steps = args
            .get("steps")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(2, 12) as usize;
        let mut spec = RampSpec::from_base(base, steps);
        if let Some(v) = args.get("l_min").and_then(|v| v.as_f64()) {
            spec.l_min = v as f32;
        }
        if let Some(v) = args.get("l_max").and_then(|v| v.as_f64()) {
            spec.l_max = v as f32;
        }
        if let Some(v) = args.get("shadow_cool_shift").and_then(|v| v.as_f64()) {
            spec.shadow_cool_shift = v as f32;
        }
        if let Some(v) = args.get("light_warm_shift").and_then(|v| v.as_f64()) {
            spec.light_warm_shift = v as f32;
        }
        vec![synthesize_ramp(&spec)]
    };

    let mut added_count = 0usize;
    if add_to_project_palette {
        let proj = store.current_mut();
        if proj.palettes.is_empty() {
            proj.palettes.push(Palette::default());
            proj.active_palette = 0;
        }
        let idx = proj.active_palette.min(proj.palettes.len() - 1);
        let pal_colors = &mut proj.palettes[idx].colors;
        for ramp in &ramps {
            for &c in ramp {
                let entry = [c.r, c.g, c.b, c.a];
                if !pal_colors.contains(&entry) {
                    pal_colors.push(entry);
                    added_count += 1;
                }
            }
        }
        if added_count > 0 {
            proj.mark_dirty();
        }
    }

    let ramps_hex: Vec<Vec<String>> = ramps
        .iter()
        .map(|r| r.iter().map(|&c| color_to_hex(c)).collect())
        .collect();

    (
        ToolCallResult::json(&json!({
            "ramps": ramps_hex,
            "added_count": added_count
        })),
        added_count > 0,
    )
}

fn handle_draw_construct(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let Some(kind) = args.get("kind").and_then(|v| v.as_str()) else {
        return (ToolCallResult::error("kind is required"), false);
    };

    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let constraints = match parse_constraints(proj, args, rect) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let default_color = proj.color;
    let color = match args.get("color").filter(|v| !v.is_null()) {
        Some(v) => match parse_color(v) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        },
        None => default_color,
    };

    let mut written = 0usize;
    let changed = match kind {
        "curve" => {
            let pts = match parse_point_list(args.get("control_points"), "control_points") {
                Ok(p) => p,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            let closed = args
                .get("closed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let filled = args
                .get("filled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let thickness = args
                .get("thickness")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 256) as u32;
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = draw_pixel_perfect_curve(
                    buf,
                    rect,
                    &pts,
                    color,
                    closed,
                    filled,
                    thickness,
                    &constraints,
                );
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "capsule" => {
            let p0 = match args.get("p0") {
                Some(v) => match parse_f32_pair(v, "p0") {
                    Ok(p) => p,
                    Err(e) => return (ToolCallResult::error(e), false),
                },
                None => match (
                    args.get("x0").and_then(|v| v.as_f64()),
                    args.get("y0").and_then(|v| v.as_f64()),
                ) {
                    (Some(x), Some(y)) => (x as f32, y as f32),
                    _ => return (ToolCallResult::error("p0 (or x0, y0) required"), false),
                },
            };
            let p1 = match args.get("p1") {
                Some(v) => match parse_f32_pair(v, "p1") {
                    Ok(p) => p,
                    Err(e) => return (ToolCallResult::error(e), false),
                },
                None => match (
                    args.get("x1").and_then(|v| v.as_f64()),
                    args.get("y1").and_then(|v| v.as_f64()),
                ) {
                    (Some(x), Some(y)) => (x as f32, y as f32),
                    _ => return (ToolCallResult::error("p1 (or x1, y1) required"), false),
                },
            };
            let r0 = match args.get("r0").and_then(|v| v.as_f64()) {
                Some(v) => v as f32,
                None => return (ToolCallResult::error("r0 required"), false),
            };
            let r1 = match args.get("r1").and_then(|v| v.as_f64()) {
                Some(v) => v as f32,
                None => return (ToolCallResult::error("r1 required"), false),
            };
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = draw_tapered_capsule(buf, rect, p0, r0, p1, r1, color, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "limb_chain" => {
            let joints = match parse_joints(args.get("joints")) {
                Ok(j) => j,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = draw_limb_chain(buf, rect, &joints, color, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "sdf_boolean" => {
            let nodes = match parse_sdf_nodes(args.get("nodes")) {
                Ok(n) => n,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = eval_sdf_boolean(buf, rect, &nodes, color, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "cylindrical_wrap" => {
            let center_x = match args.get("center_x").and_then(|v| v.as_f64()) {
                Some(v) => v as f32,
                None => return (ToolCallResult::error("center_x required"), false),
            };
            let y_top = match args.get("y_top").and_then(|v| v.as_i64()) {
                Some(v) => v as i32,
                None => return (ToolCallResult::error("y_top required"), false),
            };
            let radius_x = match args.get("radius_x").and_then(|v| v.as_f64()) {
                Some(v) => v as f32,
                None => return (ToolCallResult::error("radius_x required"), false),
            };
            let curvature_y = args
                .get("curvature_y")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            let yaw_deg = args
                .get("yaw_deg")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            let pattern = match parse_color_pattern(args.get("pattern")) {
                Ok(p) => p,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = draw_cylindrical_wrap(
                    buf,
                    rect,
                    center_x,
                    y_top,
                    radius_x,
                    curvature_y,
                    yaw_deg,
                    &pattern,
                    &constraints,
                );
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "symmetry" => {
            let axis_x = args
                .get("axis_x")
                .and_then(|v| v.as_f64())
                .map(|v| v as f32)
                .unwrap_or_else(|| rect.x as f32 + rect.w as f32 * 0.5);
            let side = match args
                .get("side")
                .and_then(|v| v.as_str())
                .unwrap_or("left_to_right")
            {
                "left_to_right" => SymmetrySourceSide::LeftToRight,
                "right_to_left" => SymmetrySourceSide::RightToLeft,
                other => {
                    return (
                        ToolCallResult::error(format!(
                            "unknown symmetry side '{other}' (expected left_to_right or right_to_left)"
                        )),
                        false,
                    )
                }
            };
            let far_scale = args
                .get("far_scale")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0) as f32;
            match edit_layer_region_undoable(proj, layer_id, rect, "Construct", |buf| {
                written = apply_symmetry(buf, rect, axis_x, side, far_scale, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        other => {
            return (
                ToolCallResult::error(format!("unknown construct kind: '{other}'")),
                false,
            )
        }
    };

    (
        ToolCallResult::json(&json!({
            "kind": kind,
            "pixels_written": written,
            "changed": changed
        })),
        changed,
    )
}

fn handle_draw_auto_outline(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let placement = match args
        .get("placement")
        .and_then(|v| v.as_str())
        .unwrap_or("outside")
    {
        "outside" => OutlinePlacement::Outside,
        "inside" => OutlinePlacement::Inside,
        other => {
            return (
                ToolCallResult::error(format!(
                    "unknown placement '{other}' (expected outside or inside)"
                )),
                false,
            )
        }
    };
    let connectivity = match args
        .get("connectivity")
        .and_then(|v| v.as_str())
        .unwrap_or("clean4")
    {
        "clean4" => OutlineConnectivity::Clean4,
        "full8" => OutlineConnectivity::Full8,
        other => {
            return (
                ToolCallResult::error(format!(
                    "unknown connectivity '{other}' (expected clean4 or full8)"
                )),
                false,
            )
        }
    };
    let color = match args.get("color").filter(|v| !v.is_null()) {
        Some(v) => match parse_color(v) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        },
        None => Color::rgba(0x14, 0x14, 0x1e, 0xff),
    };
    let selout = args
        .get("selout")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let light_dir = match args.get("light_dir").filter(|v| !v.is_null()) {
        Some(v) => match parse_vec2(v, "light_dir") {
            Ok(d) => d,
            Err(e) => return (ToolCallResult::error(e), false),
        },
        None => [-0.7, -0.7],
    };
    let outline_ramp = match parse_palette_arg(proj, args.get("outline_ramp")) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let seam_buffers = match parse_layer_buffers(proj, args.get("seam_against_layers")) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let constraints = match parse_constraints(proj, args, rect) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let opts = OutlineOptions {
        placement,
        connectivity,
        color,
        selout,
        light_dir,
        outline_ramp,
    };

    let seam_refs: Vec<&PixelBuffer> = seam_buffers.iter().collect();
    let mut written = 0usize;
    let changed = match edit_layer_region_undoable(proj, layer_id, rect, "Auto Outline", |buf| {
        written = apply_outline(buf, rect, &opts, &seam_refs, &constraints);
    }) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    (
        ToolCallResult::json(&json!({
            "pixels_written": written,
            "changed": changed
        })),
        changed,
    )
}

fn handle_draw_auto_shade(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let profile = match args
        .get("profile")
        .and_then(|v| v.as_str())
        .unwrap_or("cylinder_v")
    {
        "cylinder_v" => ShadingProfile::CylinderVertical,
        "cylinder_h" => ShadingProfile::CylinderHorizontal,
        "dome" => ShadingProfile::Dome,
        "flat_bevel" => ShadingProfile::FlatBevel {
            bevel_px: args
                .get("bevel_px")
                .and_then(|v| v.as_f64())
                .unwrap_or(2.0) as f32,
        },
        "drape" => ShadingProfile::Drape {
            folds: args.get("folds").and_then(|v| v.as_f64()).unwrap_or(3.0) as f32,
            amplitude: args
                .get("amplitude")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.35) as f32,
        },
        other => {
            return (
                ToolCallResult::error(format!("unknown shading profile '{other}'")),
                false,
            )
        }
    };

    let light_dir = match args.get("light_dir").filter(|v| !v.is_null()) {
        Some(v) => match parse_vec3(v, "light_dir") {
            Ok(d) => d,
            Err(e) => return (ToolCallResult::error(e), false),
        },
        None => [-0.55, -0.55, 0.63],
    };

    let ramp = if let Some(ramp_val) = args.get("ramp").filter(|v| !v.is_null()) {
        match parse_palette_arg(proj, Some(ramp_val)) {
            Ok(Some(r)) if !r.is_empty() => r,
            Ok(_) => return (ToolCallResult::error("ramp must not be empty"), false),
            Err(e) => return (ToolCallResult::error(e), false),
        }
    } else if let Some(base_val) = args.get("base_color").filter(|v| !v.is_null()) {
        let base = match parse_color(base_val) {
            Ok(c) => c,
            Err(e) => return (ToolCallResult::error(e), false),
        };
        let steps = args
            .get("steps")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(2, 12) as usize;
        synthesize_ramp(&RampSpec::from_base(base, steps))
    } else {
        return (
            ToolCallResult::error("either ramp or base_color is required for draw_auto_shade"),
            false,
        );
    };

    let material = match args
        .get("material")
        .and_then(|v| v.as_str())
        .unwrap_or("matte")
    {
        "matte" => MaterialKind::Matte,
        "metal" => MaterialKind::Metal,
        "cloth" => MaterialKind::Cloth,
        "rough_cluster" => MaterialKind::RoughCluster {
            seed: args.get("seed").and_then(|v| v.as_u64()).unwrap_or(42) as u32,
            density: args
                .get("density")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.35) as f32,
        },
        other => {
            return (
                ToolCallResult::error(format!("unknown material '{other}'")),
                false,
            )
        }
    };

    let dither = match args
        .get("dither")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
    {
        "none" => DitherKind::None,
        "bayer2x2" => DitherKind::Bayer2x2,
        "bayer4x4" => DitherKind::Bayer4x4,
        "checker" => DitherKind::Checker,
        "weave_h" => DitherKind::WeaveH,
        "diagonal" => DitherKind::DiagonalSlash,
        other => {
            return (
                ToolCallResult::error(format!("unknown dither '{other}'")),
                false,
            )
        }
    };

    let ao_strength = args
        .get("ao_strength")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.28) as f32;

    let target_color = match args.get("target_color").filter(|v| !v.is_null()) {
        Some(v) => match parse_color(v) {
            Ok(c) => Some(c),
            Err(e) => return (ToolCallResult::error(e), false),
        },
        None => None,
    };

    let occ_buffers = match parse_layer_buffers(proj, args.get("occluder_layers")) {
        Ok(b) => b,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let constraints = match parse_constraints(proj, args, rect) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let ramp_hex: Vec<String> = ramp.iter().map(|&c| color_to_hex(c)).collect();
    let opts = ShadingOptions {
        profile,
        light_dir,
        ramp,
        material,
        dither,
        ao_strength,
        target_color,
    };

    let occ_refs: Vec<(&PixelBuffer, (i32, i32))> = occ_buffers
        .iter()
        .map(|b| (b, (0i32, 0i32)))
        .collect();
    let mut written = 0usize;
    let changed = match edit_layer_region_undoable(proj, layer_id, rect, "Auto Shade", |buf| {
        written = apply_25d_shading(buf, rect, &opts, &occ_refs, &constraints);
    }) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    (
        ToolCallResult::json(&json!({
            "pixels_written": written,
            "changed": changed,
            "ramp": ramp_hex
        })),
        changed,
    )
}

fn handle_edit_component_or_warp(
    store: &mut ProjectStore,
    args: &Value,
) -> (ToolCallResult, bool) {
    let Some(mode) = args.get("mode").and_then(|v| v.as_str()) else {
        return (ToolCallResult::error("mode is required"), false);
    };

    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let layer_id = match resolve_layer_id(proj, args) {
        Ok(id) => id,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let constraints = match parse_constraints(proj, args, rect) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    let mut written = 0usize;
    let changed = match mode {
        "component" => {
            let Some(component_id) = args.get("component_id").and_then(|v| v.as_u64()) else {
                return (
                    ToolCallResult::error("component_id is required for mode='component'"),
                    false,
                );
            };
            let component_id = component_id as u32;
            let eight_connected = args
                .get("eight_connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let Some(op_name) = args.get("op").and_then(|v| v.as_str()) else {
                return (
                    ToolCallResult::error("op is required for mode='component'"),
                    false,
                );
            };
            let edit_op = match op_name {
                "move" => {
                    let dx = args.get("dx").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let dy = args.get("dy").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    ComponentEditOp::Move { dx, dy }
                }
                "erase" => ComponentEditOp::Erase,
                "recolor_ramp" => {
                    let ramp = match parse_palette_arg(proj, args.get("ramp")) {
                        Ok(Some(r)) if !r.is_empty() => r,
                        Ok(_) => {
                            return (
                                ToolCallResult::error("non-empty ramp is required for op='recolor_ramp'"),
                                false,
                            )
                        }
                        Err(e) => return (ToolCallResult::error(e), false),
                    };
                    ComponentEditOp::RecolorRamp { ramp }
                }
                "rotate" => {
                    let angle_deg = match args.get("angle_deg").and_then(|v| v.as_f64()) {
                        Some(v) => v as f32,
                        None => {
                            return (
                                ToolCallResult::error("angle_deg is required for op='rotate'"),
                                false,
                            )
                        }
                    };
                    let algorithm = match args
                        .get("algorithm")
                        .and_then(|v| v.as_str())
                        .unwrap_or("rotsprite")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "rotsprite" => TransformAlgorithm::RotSprite,
                        "clean_edge" | "cleanedge" => TransformAlgorithm::CleanEdge,
                        "rotxel" => TransformAlgorithm::Rotxel,
                        "pyx_rot" | "pyxrot" => TransformAlgorithm::PyxRot,
                        other => {
                            return (
                                ToolCallResult::error(format!(
                                    "unknown rotate algorithm '{other}' (expected rotsprite, clean_edge, rotxel, or pyx_rot)"
                                )),
                                false,
                            )
                        }
                    };
                    ComponentEditOp::Rotate {
                        angle_deg,
                        algorithm,
                    }
                }
                other => {
                    return (
                        ToolCallResult::error(format!("unknown component op '{other}'")),
                        false,
                    )
                }
            };

            let pixels = {
                let Some(layer) = proj.layers.layer(layer_id) else {
                    return (
                        ToolCallResult::error(format!("layer {} not found", layer_id.as_u64())),
                        false,
                    );
                };
                let cmap = analyze_components(&layer.buffer, rect, eight_connected);
                cmap.component_pixels(component_id)
            };
            if pixels.is_empty() {
                return (
                    ToolCallResult::error(format!(
                        "component_id {component_id} not found in region"
                    )),
                    false,
                );
            }

            match edit_layer_region_undoable(proj, layer_id, rect, "Component / Warp", |buf| {
                written = edit_component_pixels(buf, rect, &pixels, &edit_op, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        "anchor_warp" => {
            let anchors = match parse_anchor_pairs(args.get("anchors")) {
                Ok(a) => a,
                Err(e) => return (ToolCallResult::error(e), false),
            };
            let falloff_radius = args
                .get("falloff_radius")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            match edit_layer_region_undoable(proj, layer_id, rect, "Component / Warp", |buf| {
                written =
                    piecewise_anchor_warp(buf, rect, &anchors, falloff_radius, &constraints);
            }) {
                Ok(c) => c,
                Err(e) => return (ToolCallResult::error(e), false),
            }
        }
        other => {
            return (
                ToolCallResult::error(format!(
                    "unknown mode '{other}' (expected component or anchor_warp)"
                )),
                false,
            )
        }
    };

    (
        ToolCallResult::json(&json!({
            "mode": mode,
            "pixels_written": written,
            "changed": changed
        })),
        changed,
    )
}

fn handle_compile_sprite(store: &mut ProjectStore, args: &Value) -> (ToolCallResult, bool) {
    let proj = store.current_mut();
    let (cw, ch) = proj.layers.canvas_size();
    let rect = match parse_region_or_rect(args, cw, ch, proj.tile_size) {
        Ok(r) => r,
        Err(e) => return (ToolCallResult::error(e), false),
    };
    let clear_target_layers = args
        .get("clear_target_layers")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let recipe_val = args.get("recipe").filter(|v| !v.is_null()).unwrap_or(args);
    let recipe: SpriteRecipe = match serde_json::from_value(recipe_val.clone()) {
        Ok(r) => r,
        Err(e) => {
            return (
                ToolCallResult::error(format!("invalid sprite recipe: {e}")),
                false,
            )
        }
    };

    let rw = rect.w as usize;
    let rh = rect.h as usize;
    let compiled = match compile_recipe_into_buffers(&recipe, rw, rh) {
        Ok(c) => c,
        Err(e) => return (ToolCallResult::error(e), false),
    };

    // Group/accumulate compiled parts per target layer_name in encounter order.
    let mut layer_order: Vec<String> = Vec::new();
    let mut merged_by_layer: HashMap<String, PixelBuffer> = HashMap::new();
    for part in &compiled.parts {
        if !merged_by_layer.contains_key(&part.layer_name) {
            layer_order.push(part.layer_name.clone());
            merged_by_layer.insert(part.layer_name.clone(), PixelBuffer::new(rw, rh));
        }
        let dst = merged_by_layer.get_mut(&part.layer_name).unwrap();
        let copy_w = rw.min(part.buffer.width());
        let copy_h = rh.min(part.buffer.height());
        for ly in 0..copy_h {
            for lx in 0..copy_w {
                if let Some(c) = part.buffer.get_pixel(lx, ly) {
                    if c.a > 0 {
                        dst.set_pixel(lx, ly, c);
                    }
                }
            }
        }
    }

    // Validate no existing target layer is locked before mutating project state.
    for layer_name in &layer_order {
        if let Some(existing) = proj
            .layers
            .iter()
            .find(|l| !l.is_group && l.name == *layer_name)
        {
            if existing.locked {
                return (
                    ToolCallResult::error(format!("target layer '{layer_name}' is locked")),
                    false,
                );
            }
        }
    }

    let mut composite_cmd = CompositeCommand::new("Compile Sprite");
    let mut layer_reports = Vec::with_capacity(layer_order.len());

    for layer_name in &layer_order {
        let part_buf = &merged_by_layer[layer_name];
        let opaque_pixels = count_opaque_pixels(part_buf);
        let existing_id = proj
            .layers
            .iter()
            .find(|l| !l.is_group && l.name == *layer_name)
            .map(|l| l.id);

        if let Some(id) = existing_id {
            let recorder = {
                let layer = proj.layers.layer(id).unwrap();
                DeltaRecorder::begin("Compile Sprite", id, &layer.buffer, rect)
            };
            {
                let layer = proj.layers.layer_mut(id).unwrap();
                if clear_target_layers {
                    for py in rect.y..(rect.y + rect.h) {
                        for px in rect.x..(rect.x + rect.w) {
                            layer
                                .buffer
                                .set_pixel(px as usize, py as usize, Color::TRANSPARENT);
                        }
                    }
                }
                for ly in 0..rh {
                    for lx in 0..rw {
                        if let Some(c) = part_buf.get_pixel(lx, ly) {
                            if c.a > 0 {
                                layer.buffer.set_pixel(
                                    (rect.x + lx as i32) as usize,
                                    (rect.y + ly as i32) as usize,
                                    c,
                                );
                            }
                        }
                    }
                }
            }
            if let Some(rec) = recorder {
                let layer = proj.layers.layer(id).unwrap();
                if !rec.is_empty_delta(&layer.buffer) {
                    composite_cmd.push(Box::new(rec.finish(&layer.buffer)));
                }
            }
            layer_reports.push(json!({
                "name": layer_name,
                "id": id.as_u64(),
                "created": false,
                "opaque_pixels": opaque_pixels
            }));
        } else {
            let id = proj.layers.add_layer(layer_name);
            {
                let layer = proj.layers.layer_mut(id).unwrap();
                for ly in 0..rh {
                    for lx in 0..rw {
                        if let Some(c) = part_buf.get_pixel(lx, ly) {
                            if c.a > 0 {
                                layer.buffer.set_pixel(
                                    (rect.x + lx as i32) as usize,
                                    (rect.y + ly as i32) as usize,
                                    c,
                                );
                            }
                        }
                    }
                }
            }
            let populated = proj.layers.layer(id).unwrap().clone();
            let pos = proj.layers.iter().position(|l| l.id == id).unwrap();
            composite_cmd.push(Box::new(LayerAddCommand::new(populated, pos)));
            layer_reports.push(json!({
                "name": layer_name,
                "id": id.as_u64(),
                "created": true,
                "opaque_pixels": opaque_pixels
            }));
        }
    }

    let mutated = !composite_cmd.is_empty();
    if mutated {
        proj.undo.push(Box::new(composite_cmd));
        proj.mark_dirty();
    }

    let resolved_palettes: HashMap<String, Vec<String>> = compiled
        .resolved_palettes
        .iter()
        .map(|(k, colors)| (k.clone(), colors.iter().map(|&c| color_to_hex(c)).collect()))
        .collect();

    let lint_json = compiled.lint_report.as_ref().map(lint_report_to_json);

    (
        ToolCallResult::json(&json!({
            "rect": rect_to_json(rect),
            "layers": layer_reports,
            "resolved_palettes": resolved_palettes,
            "autofix": compiled.autofix_summary,
            "lint": lint_json
        })),
        mutated,
    )
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn get_source_buffer(proj: &ProjectSession, args: &Value) -> Result<PixelBuffer, String> {
    let has_id = args.get("layer_id").is_some_and(|v| !v.is_null());
    let has_name = args.get("layer_name").is_some_and(|v| !v.is_null());
    if has_id || has_name {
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

pub(crate) fn find_layer_buffer_by_name(
    proj: &ProjectSession,
    name: &str,
) -> Result<PixelBuffer, String> {
    let layer = proj
        .layers
        .iter()
        .find(|l| !l.is_group && l.name == name)
        .ok_or_else(|| format!("layer_name '{name}' not found"))?;
    Ok(layer.buffer.duplicate())
}

fn parse_layer_buffers(
    proj: &ProjectSession,
    val: Option<&Value>,
) -> Result<Vec<PixelBuffer>, String> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let arr = v
        .as_array()
        .ok_or_else(|| "layer list must be an array of layer names".to_owned())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let name = item
            .as_str()
            .ok_or_else(|| "layer name must be a string".to_owned())?;
        out.push(find_layer_buffer_by_name(proj, name)?);
    }
    Ok(out)
}

fn project_palette_colors(proj: &ProjectSession) -> Vec<Color> {
    proj.palettes
        .get(proj.active_palette)
        .map(|p| p.entries().iter().map(|&c| Color::from(c)).collect())
        .unwrap_or_default()
}

pub(crate) fn parse_palette_arg(
    proj: &ProjectSession,
    val: Option<&Value>,
) -> Result<Option<Vec<Color>>, String> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(s) = v.as_str() {
        if s.eq_ignore_ascii_case("project") {
            return Ok(Some(project_palette_colors(proj)));
        }
        return Err(format!(
            "invalid palette specifier '{s}' (expected array of colors or 'project')"
        ));
    }
    if let Some(arr) = v.as_array() {
        let mut colors = Vec::with_capacity(arr.len());
        for item in arr {
            colors.push(parse_color(item)?);
        }
        return Ok(Some(colors));
    }
    Err("palette must be an array of colors or 'project'".to_owned())
}

fn get_constraint_field<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get("constraints")
        .and_then(|c| c.get(key))
        .filter(|v| !v.is_null())
        .or_else(|| args.get(key).filter(|v| !v.is_null()))
}

pub(crate) fn has_any_constraints(args: &Value) -> bool {
    get_constraint_field(args, "alpha_lock")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || get_constraint_field(args, "palette_lock").is_some()
        || get_constraint_field(args, "clip_layer_name").is_some()
        || get_constraint_field(args, "forbid_layer_name").is_some()
}

pub(crate) fn parse_constraints(
    proj: &ProjectSession,
    args: &Value,
    rect: Rect2i,
) -> Result<EditConstraints, String> {
    let alpha_lock = get_constraint_field(args, "alpha_lock")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let palette_lock = parse_palette_arg(proj, get_constraint_field(args, "palette_lock"))?;
    let clip_name = get_constraint_field(args, "clip_layer_name").and_then(|v| v.as_str());
    let max_expand_px = get_constraint_field(args, "max_expand_px")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .clamp(0, 256) as i32;
    let forbid_name = get_constraint_field(args, "forbid_layer_name").and_then(|v| v.as_str());

    let clip_mask = if clip_name.is_some() || forbid_name.is_some() {
        let ref_buf = match clip_name {
            Some(name) => Some(find_layer_buffer_by_name(proj, name)?),
            None => None,
        };
        let forbid_buf = match forbid_name {
            Some(name) => Some(find_layer_buffer_by_name(proj, name)?),
            None => None,
        };
        Some(ClipMask::build(
            rect,
            ref_buf.as_ref(),
            max_expand_px,
            forbid_buf.as_ref(),
        ))
    } else {
        None
    };

    Ok(EditConstraints {
        alpha_lock,
        palette_lock,
        clip_mask,
    })
}

pub(crate) fn rgba_to_hex(rgba: [u8; 4]) -> String {
    color_to_hex(Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]))
}

fn rect_to_json(r: Rect2i) -> Value {
    json!({ "x": r.x, "y": r.y, "width": r.w, "height": r.h })
}

pub(crate) fn lint_report_to_json(report: &LintReport) -> Value {
    let low_contrast: Vec<Value> = report
        .low_contrast_pairs
        .iter()
        .map(|p| {
            json!({
                "color_a": rgba_to_hex(p.color_a),
                "color_b": rgba_to_hex(p.color_b),
                "oklab_distance": p.oklab_distance
            })
        })
        .collect();

    json!({
        "rect": {
            "x": report.rect[0],
            "y": report.rect[1],
            "width": report.rect[2],
            "height": report.rect[3]
        },
        "opaque_pixels": report.opaque_pixels,
        "unique_colors": report.unique_colors,
        "exterior_orphans": report.exterior_orphans,
        "isolated_detail_pixels": report.isolated_detail_pixels,
        "pinholes": report.pinholes,
        "doubles": report.doubles,
        "jaggies": report.jaggies,
        "banding_runs": report.banding_runs,
        "pillow_shading_warning": report.pillow_shading_warning,
        "pillow_shading_score": report.pillow_shading_score,
        "palette_leaks": report.palette_leaks,
        "low_contrast_pairs": low_contrast,
        "border_clipping": {
            "top": report.border_clipping.top,
            "bottom": report.border_clipping.bottom,
            "left": report.border_clipping.left,
            "right": report.border_clipping.right
        }
    })
}

fn count_opaque_pixels(buf: &PixelBuffer) -> usize {
    let mut count = 0usize;
    for y in 0..buf.height() {
        for x in 0..buf.width() {
            if let Some(c) = buf.get_pixel(x, y) {
                if c.a > 0 {
                    count += 1;
                }
            }
        }
    }
    count
}

fn parse_f32_pair(v: &Value, label: &str) -> Result<(f32, f32), String> {
    if let Some(arr) = v.as_array() {
        if arr.len() == 2 {
            let x = arr[0]
                .as_f64()
                .ok_or_else(|| format!("{label}[0] must be a number"))? as f32;
            let y = arr[1]
                .as_f64()
                .ok_or_else(|| format!("{label}[1] must be a number"))? as f32;
            if !x.is_finite() || !y.is_finite() {
                return Err(format!("{label} coordinates must be finite"));
            }
            return Ok((x, y));
        }
    } else if let Some(obj) = v.as_object() {
        if let (Some(x), Some(y)) = (
            obj.get("x").and_then(|n| n.as_f64()),
            obj.get("y").and_then(|n| n.as_f64()),
        ) {
            let (x, y) = (x as f32, y as f32);
            if !x.is_finite() || !y.is_finite() {
                return Err(format!("{label} coordinates must be finite"));
            }
            return Ok((x, y));
        }
    }
    Err(format!("{label} must be [x, y] or {{x, y}}"))
}

fn parse_vec2(v: &Value, label: &str) -> Result<[f32; 2], String> {
    let (x, y) = parse_f32_pair(v, label)?;
    Ok([x, y])
}

fn parse_vec3(v: &Value, label: &str) -> Result<[f32; 3], String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{label} must be [x, y, z]"))?;
    if arr.len() != 3 {
        return Err(format!("{label} must have 3 elements"));
    }
    let x = arr[0]
        .as_f64()
        .ok_or_else(|| format!("{label}[0] must be a number"))? as f32;
    let y = arr[1]
        .as_f64()
        .ok_or_else(|| format!("{label}[1] must be a number"))? as f32;
    let z = arr[2]
        .as_f64()
        .ok_or_else(|| format!("{label}[2] must be a number"))? as f32;
    Ok([x, y, z])
}

fn parse_point_list(val: Option<&Value>, label: &str) -> Result<Vec<(f32, f32)>, String> {
    let arr = val
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("{label} array is required"))?;
    if arr.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        out.push(parse_f32_pair(item, &format!("{label}[{i}]"))?);
    }
    Ok(out)
}

fn parse_joints(val: Option<&Value>) -> Result<Vec<(f32, f32, f32)>, String> {
    let arr = val
        .and_then(|v| v.as_array())
        .ok_or_else(|| "joints array is required".to_owned())?;
    if arr.is_empty() {
        return Err("joints must not be empty".to_owned());
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        if let Some(a) = item.as_array() {
            if a.len() == 3 {
                let x = a[0]
                    .as_f64()
                    .ok_or_else(|| format!("joints[{i}][0] must be a number"))?
                    as f32;
                let y = a[1]
                    .as_f64()
                    .ok_or_else(|| format!("joints[{i}][1] must be a number"))?
                    as f32;
                let r = a[2]
                    .as_f64()
                    .ok_or_else(|| format!("joints[{i}][2] must be a number"))?
                    as f32;
                out.push((x, y, r));
                continue;
            }
        } else if let Some(obj) = item.as_object() {
            if let (Some(x), Some(y), Some(r)) = (
                obj.get("x").and_then(|n| n.as_f64()),
                obj.get("y").and_then(|n| n.as_f64()),
                obj.get("r").and_then(|n| n.as_f64()),
            ) {
                out.push((x as f32, y as f32, r as f32));
                continue;
            }
        }
        return Err(format!("joints[{i}] must be [x, y, r] or {{x, y, r}}"));
    }
    Ok(out)
}

fn parse_sdf_nodes(val: Option<&Value>) -> Result<Vec<SdfNode>, String> {
    let arr = val
        .and_then(|v| v.as_array())
        .ok_or_else(|| "nodes array is required for sdf_boolean".to_owned())?;
    if arr.is_empty() {
        return Err("nodes must not be empty".to_owned());
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let op: SdfOp = if let Some(op_val) = item.get("op") {
            if op_val.is_object() {
                serde_json::from_value(op_val.clone())
                    .map_err(|e| format!("nodes[{i}].op invalid: {e}"))?
            } else if let Some(op_str) = op_val.as_str() {
                match op_str {
                    "union" => SdfOp::Union,
                    "smooth_union" => SdfOp::SmoothUnion {
                        k: item.get("k").and_then(|v| v.as_f64()).unwrap_or(1.5) as f32,
                    },
                    "subtract" => SdfOp::Subtract,
                    "intersect" => SdfOp::Intersect,
                    other => {
                        return Err(format!("nodes[{i}].op unknown: '{other}'"));
                    }
                }
            } else {
                return Err(format!("nodes[{i}].op must be string or object"));
            }
        } else {
            SdfOp::Union
        };

        let prim_val = item.get("primitive").unwrap_or(item);
        let primitive: SdfPrimitive = serde_json::from_value(prim_val.clone())
            .map_err(|e| format!("nodes[{i}] primitive invalid: {e}"))?;
        out.push(SdfNode { op, primitive });
    }
    Ok(out)
}

fn parse_color_pattern(val: Option<&Value>) -> Result<Vec<Vec<Option<Color>>>, String> {
    let rows = val
        .and_then(|v| v.as_array())
        .ok_or_else(|| "pattern 2D array is required for cylindrical_wrap".to_owned())?;
    let mut out = Vec::with_capacity(rows.len());
    for (r_idx, row_val) in rows.iter().enumerate() {
        let row_arr = row_val
            .as_array()
            .ok_or_else(|| format!("pattern[{r_idx}] must be an array"))?;
        let mut row = Vec::with_capacity(row_arr.len());
        for cell in row_arr {
            if cell.is_null() {
                row.push(None);
            } else if let Some(s) = cell.as_str() {
                let trimmed = s.trim();
                if trimmed.is_empty() || trimmed == "." {
                    row.push(None);
                } else {
                    row.push(Some(parse_color(cell)?));
                }
            } else {
                row.push(Some(parse_color(cell)?));
            }
        }
        out.push(row);
    }
    Ok(out)
}

fn parse_anchor_pairs(val: Option<&Value>) -> Result<Vec<AnchorPair>, String> {
    let arr = val
        .and_then(|v| v.as_array())
        .ok_or_else(|| "anchors array is required for mode='anchor_warp'".to_owned())?;
    if arr.is_empty() {
        return Err("anchors must not be empty".to_owned());
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let src_val = item
            .get("src")
            .ok_or_else(|| format!("anchors[{i}].src is required"))?;
        let dst_val = item
            .get("dst")
            .ok_or_else(|| format!("anchors[{i}].dst is required"))?;
        let src = parse_f32_pair(src_val, &format!("anchors[{i}].src"))?;
        let dst = parse_f32_pair(dst_val, &format!("anchors[{i}].dst"))?;
        out.push(AnchorPair { src, dst });
    }
    Ok(out)
}
