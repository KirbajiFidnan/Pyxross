//! MCP (Model Context Protocol) JSON-RPC 2.0 protocol types and helpers.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::mcp::base64;

/// MCP protocol version advertised during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Server name advertised during `initialize`.
pub const SERVER_NAME: &str = "pyxross-workshop";

/// Server version (single source of truth from `Cargo.toml`).
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

// Standard JSON-RPC 2.0 error codes.
pub const ERR_PARSE: i32 = -32700;
pub const ERR_INVALID_REQUEST: i32 = -32600;
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const ERR_INVALID_PARAMS: i32 = -32602;
pub const ERR_INTERNAL: i32 = -32603;

/// Incoming JSON-RPC 2.0 message.
#[derive(Clone, Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 error object.
#[derive(Clone, Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response.
#[derive(Clone, Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": ERR_INTERNAL, "message": "failed to serialize response" }
            })
        })
    }
}

/// Metadata for a single MCP tool exposed via `tools/list`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Content block returned inside a `tools/call` result.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

/// Result of invoking a tool (`tools/call`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallResult {
    pub content: Vec<ContentBlock>,
    #[serde(skip_serializing_if = "is_false")]
    pub is_error: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl ToolCallResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text { text: text.into() }],
            is_error: false,
        }
    }

    pub fn json(val: &Value) -> Self {
        let text = serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string());
        Self::text(text)
    }

    pub fn image_png(png_bytes: &[u8], caption: Option<Value>) -> Self {
        let mut content = Vec::with_capacity(2);
        if let Some(meta) = caption {
            content.push(ContentBlock::Text {
                text: serde_json::to_string_pretty(&meta).unwrap_or_else(|_| meta.to_string()),
            });
        }
        content.push(ContentBlock::Image {
            data: base64::encode(png_bytes),
            mime_type: "image/png".to_owned(),
        });
        Self {
            content,
            is_error: false,
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text { text: msg.into() }],
            is_error: true,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({ "content": [], "isError": true }))
    }
}

/// Metadata for a read-only MCP resource exposed via `resources/list`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDef {
    pub uri: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
}

/// Resource payload returned by `resources/read`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceContent {
    pub uri: String,
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

/// Argument metadata for an MCP prompt exposed via `prompts/list`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptArgument {
    pub name: &'static str,
    pub description: &'static str,
    pub required: bool,
}

/// Metadata for an MCP prompt exposed via `prompts/list`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptDef {
    pub name: &'static str,
    pub description: &'static str,
    pub arguments: Vec<PromptArgument>,
}

/// Text content block returned inside a `prompts/get` message.
#[derive(Clone, Debug, Serialize)]
pub struct PromptContent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub text: String,
}

impl PromptContent {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: "text",
            text: text.into(),
        }
    }
}

/// Message returned inside a `prompts/get` result.
#[derive(Clone, Debug, Serialize)]
pub struct PromptMessage {
    pub role: &'static str,
    pub content: PromptContent,
}

/// Build the standard MCP `initialize` response payload.
pub fn initialize_result(client_protocol: Option<&str>) -> Value {
    let negotiated = match client_protocol {
        Some(v) if !v.is_empty() => v,
        _ => MCP_PROTOCOL_VERSION,
    };
    json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false },
            "prompts": { "listChanged": false }
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION
        },
        "instructions": concat!(
            "Pyxross Workshop embedded MCP server (every edit is recorded on the undo stack).\n\n",
            "REGION = FRAME MODEL:\n",
            "- tile_width x tile_height defines the Region (cell/frame) size on the unified canvas (cols = canvas_w / tile_w, rows = canvas_h / tile_h). ",
            "Each region cell (col, row) maps to pixel rect (col * tile_w, row * tile_h, tile_w, tile_h).\n",
            "- Rule for spritesheets & single assets: ALWAYS set tile_width and tile_height equal to one frame's dimensions in project_new or import_png (or adjust via project_set_tile_size). ",
            "Example: 9 frames of 160x224 -> canvas 1440x224, tile_width: 160, tile_height: 224 (9x1 region grid). Never leave default 16x16 and define arbitrary custom-rect frames.\n\n",
            "RECOMMENDED AI PIXEL-ART WORKFLOW:\n",
            "- Inspect structure: project_get_info + canvas_analyze (occupied regions, color histogram, tight bbox).\n",
            "- Inspect visually: canvas_snapshot(region={col,row}, scale=4, checkerboard=true, grid=true) for visual overview AND canvas_inspect_ascii(region={col,row}) for pixel-exact coordinates & exact hex colors.\n",
            "- Draw precisely: use draw_ascii_grid (palette legend + 2D character grid) to draw complete sprites/tiles in one undoable call without coordinate math errors, or draw_* primitives.\n",
            "- Animate cleanly: use anim_add_frames with region {col, row} or {region_index} addressing.\n\n",
            "AI PIXEL-ART CAD, 2.5D SHADING & LINTER WORKFLOW:\n",
            "- compile_sprite: declaratively compile multi-layer sprites (shapes, symmetry, 2.5D shading, inter-layer AO, sel-out outlines, autofix, lint) in one atomic undoable step.\n",
            "- palette_synthesize_ramp: synthesize OKLab hue-shifted dark-to-light pixel-art ramps from a base color or extract ramps from canvas.\n",
            "- draw_construct: pixel-perfect splines, tapered capsules/limb chains, 2D SDF booleans, cylindrical surface wrap, and symmetry with alpha/palette/silhouette clip locks.\n",
            "- draw_auto_shade: non-pillow 2.5D shading (cylinder_v, cylinder_h, dome, flat_bevel, drape), inter-layer occluder AO, material shaders (matte, metal, cloth, rough_cluster), and pixel-art dithering.\n",
            "- draw_auto_outline: outside/inside 1px outlines, directional sel-out, and inter-layer articulation seams.\n",
            "- canvas_perceive: connected components + adjacency graph, Zhang-Suen skeleton/constrictions, and layer-fit overhang/gap audit.\n",
            "- canvas_diagnostic_snapshot: zoom PNG with exact coordinate rulers, pixel grid, component boxes, and lint defect overlays.\n",
            "- canvas_lint & canvas_autofix: detect and safely fix pinholes, exterior orphans, L-corner doubles, jaggies, banding, pillow-shading, and palette leaks.\n",
            "- edit_component_or_warp: surgical component move/erase/recolor/RotSprite-rotate or palette-pure piecewise anchor warp.\n\n",
            "MULTI-DIRECTION SPRITE & VERIFICATION WORKFLOW:\n",
            "- Spaced+ruled ASCII & symbols: lock 1-char palette keys via palette_symbols_get/set, then inspect with canvas_inspect_ascii(spaced=true, rulers=true, use_project_symbols=true) for unambiguous coordinates.\n",
            "- Anatomy & fit measurement: use canvas_silhouette_profile for row widths/spans, canvas_overlay to compare layer overlap/IoU, and landmark_get/set to anchor shared joints and hems across directions.\n",
            "- Constrained drafting: pass clip_layer_name, max_expand_px, forbid_layer_name, and dry_run on draw_* tools; bootstrap symmetric or adjacent views with region_copy and region_mirror.\n",
            "- Validation gates: run region_ready_check on every finished direction, canvas_compare for exact/mirror diffs, and anim_consistency_report across all frames.\n",
            "- Safety & guided plans: save milestones with checkpoint_save/restore, preview 3D massing with render_voxel_guide, and fetch live workflows via prompts/get (dress_all_directions, sprite_direction_loop)."
        )
    })
}
